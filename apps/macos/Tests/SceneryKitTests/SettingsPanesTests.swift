import Foundation
import Testing
@testable import SceneryKit

private let now = RunnerJSON.parseDate("2026-12-02T16:02:00Z")!

struct SettingsPanesTests {
    @Test func freePanes() {
        #expect(SettingsPanes.panes(teamsMode: false) == [.general, .teamsOffer])
        #expect(SettingsPanes.title(.general) == "General")
        #expect(SettingsPanes.title(.teamsOffer) == "Scenery for Teams")
    }

    @Test func teamsPanes() {
        #expect(SettingsPanes.panes(teamsMode: true) == [.general, .account, .runner])
        #expect(SettingsPanes.title(.account) == "Account")
        #expect(SettingsPanes.title(.runner) == "Runner")
        #expect([SettingsPane.general, .teamsOffer, .account, .runner].map(SettingsPanes.symbol)
            == ["gearshape", "person.2", "person.crop.circle", "terminal"])
    }

    @Test func noLockedRow() throws {
        let sources = Fixtures.packageRoot.appendingPathComponent("Sources")
        let files = FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)?
            .compactMap { $0 as? URL }.filter { $0.pathExtension == "swift" } ?? []
        #expect(!files.isEmpty)
        for file in files where file.lastPathComponent != "Copy.swift" {
            let text = try String(contentsOf: file, encoding: .utf8)
            #expect(!text.contains("settingsRunnerLocked"), "\(file.lastPathComponent)")
        }
        #expect(!CopyKey.allCases.map(\.rawValue).contains("settingsRunnerLocked"))
    }

    @Test func connectWording() {
        #expect(Copy.text(.connectButton) == "Connect…")
        for key in CopyKey.allCases {
            #expect(!Copy.text(key).contains("Enable"), "\(key)")
        }
    }

    // MARK: Account

    private func account(_ file: String, section: Bool = true, running: Bool = false) throws -> AccountPanePresentation {
        let s = try Fixtures.status(file)
        let sec = RunnerSectionPresentation.make(s, appInstalledAgent: true, toolErrors: nil, now: now)
        return AccountPanePresentation.make(status: s, section: sec, signInAgainRunning: running)
    }

    @Test func signedInAccountShowsEmailOrgServer() throws {
        let p = try account("status-user-agent-signed-in.json")
        #expect(p.stateTitle == "Signed in" && p.stateAction == .none)
        #expect(p.email == "ada@example.com" && p.organization == "Example Co")
        #expect(p.server == "https://dev.scenery.dev")
        #expect(p.signOutVisible)
    }

    @Test func revokedReadsSignedOutByIT() throws {
        let p = try account("status-user-agent-sign-in-revoked.json")
        #expect(p.stateTitle == "Signed out by IT")
        #expect(p.stateSub == "IT signed this Mac out of Scenery. Pair it again to keep syncing.")
        #expect(p.stateAction == .pairAgain)
    }

    @Test func endedAndUnreadableOfferSignInAgain() throws {
        #expect(try account("status-user-agent-sign-in-ended.json").stateAction == .signInAgain)
        #expect(try account("status-user-agent-sign-in-unreadable.json").stateAction == .signInAgain)
        #expect(try account("status-user-agent-sign-in-ended.json", running: true).stateAction == .cancelSignIn)
    }

    @Test func lockedKeychainStaysSignedInWithItsSub() throws {
        let p = try account("status-user-agent-sign-in-locked.json")
        #expect(p.stateTitle == "Signed in" && p.stateSub == "The Mac's keychain is locked" && p.stateAction == .none)
    }

    // MARK: Runner checks

    private func rows(_ spec: [(DoctorStatus, String)]) -> [CheckRow] {
        spec.map { CheckRow(label: $0.1, status: $0.0, detail: nil) }
    }

    @Test func checksShowOnlyFailingAndWarning() {
        let s = RunnerChecks.summarize(rows([(.ok, "a"), (.fail, "b"), (.warn, "c"), (.ok, "d")]))
        #expect(s.lines.map(\.label) == ["b", "c"])
        #expect(s.lines.map(\.status.word) == ["Failed", "Warning"])
        #expect(s.summary == "2 checks passed")
        #expect(s.all.count == 4)
    }

    @Test func checksCapAndCountTheRest() {
        var spec: [(DoctorStatus, String)] = [(.fail, "f1"), (.fail, "f2"), (.fail, "f3")]
        spec += (1...6).map { (DoctorStatus.warn, "w\($0)") }
        spec += (1...7).map { (DoctorStatus.ok, "ok\($0)") }
        let s = RunnerChecks.summarize(rows(spec), limit: 5)
        #expect(s.lines.map(\.label) == ["f1", "f2", "f3", "w1", "w2"])
        #expect(s.summary == "4 more warnings and 7 checks passed")
    }

    @Test func checksSummaryIsNilWhenNothingIsLeft() {
        #expect(RunnerChecks.summarize(rows([(.fail, "a")])).summary == nil)
        #expect(RunnerChecks.summarize(rows([(.warn, "a"), (.ok, "b")])).summary == "1 check passed")
    }
}
