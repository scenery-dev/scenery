import Foundation
import Testing
@testable import SceneryKit

/// A stand-in for the Darwin notification: tests fire it by hand.
@MainActor
final class FakeObserver: RunnerChangeObserving {
    var handler: (@MainActor () -> Void)?
    private(set) var starts = 0
    private(set) var stops = 0
    func start(onChange: @escaping @MainActor () -> Void) {
        starts += 1
        handler = onChange
    }
    func stop() {
        stops += 1
        handler = nil
    }
    func fire() { handler?() }
}

final class FakeLoginItem: LoginItemControlling, @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [Bool] = []
    var calls: [Bool] { lock.lock(); defer { lock.unlock() }; return recorded }
    var registered = false
    var isRegistered: Bool { lock.lock(); defer { lock.unlock() }; return registered }
    func set(_ on: Bool) { lock.lock(); recorded.append(on); registered = on; lock.unlock() }
}

private let devRegistry = "https://dev.scenery.dev"

@MainActor
private struct Rig {
    let folder: AppFolder
    let handover: FakeHandoverClient
    let runner: FakeRunnerClient
    let app: AppModel
    let observer = FakeObserver()
    let loginItem = FakeLoginItem()
    var records: EnableRecordStore { EnableRecordStore(folder: folder) }
    let menu: MenuBarModel
    var shown: ShownCounter

    init(status file: String, record: EnableRecord? = nil, scan: Bool = false, snapshot: InventorySnapshot? = nil) throws {
        folder = tempFolder()
        if scan {
            _ = try ScanStore(folder: folder).save(InventorySnapshot(
                inventory: try Fixtures.inventory("inventory-unmanaged.json"),
                raw: try Fixtures.data("inventory-unmanaged.json")))
        }
        if let snapshot {
            _ = try ScanStore(folder: folder).save(snapshot)
        }
        if let record { try EnableRecordStore(folder: folder).save(record) }
        handover = FakeHandoverClient(status: .success(try Fixtures.status(file)))
        runner = try FakeRunnerClient()
        let login = loginItem
        app = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                       registry: URL(string: "https://app.scenery.dev")!, handover: handover,
                       bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                       home: URL(fileURLWithPath: "/Users/ada"), enableRecords: EnableRecordStore(folder: folder),
                       loginItem: login)
        shown = ShownCounter()
        let counter = shown
        menu = MenuBarModel(app: app, runner: runner, observer: observer,
                            now: { Date(timeIntervalSince1970: 1_800_000_000) },
                            locale: Locale(identifier: "en_US"),
                            showWindow: { counter.count += 1 })
    }

    func attention(_ items: [SyncAttentionItem], signIn: SignInState = .ok, lastSync: String? = nil) {
        runner.syncAttentionResult = .success(SyncAttentionReport(signIn: signIn, lastSync: lastSync, items: items))
    }

    var attentionCalls: Int { runner.calls.filter { $0 == .syncAttention }.count }
}

@MainActor final class ShownCounter { var count = 0 }

private func held(_ id: String = "skill:shared:notes", _ name: String = "notes") -> SyncAttentionItem {
    SyncAttentionItem(id: id, kind: .skill, name: name, state: .held, reason: "slug_collision")
}

@MainActor
struct MenuBarModelTests {

    // MARK: Task 13: the Action needed menu, the dot, Sync now

    // MARK: Task 13 fix round 1: Sync now results

    @Test func eachSyncNowFailureKindHasItsText() async throws {
        let cases: [(Result<SyncNowResult, RunnerError>, String, Bool)] = [
            (.success(SyncNowResult(started: false, message: "The runner is not running.")), "The runner isn't running", false),
            (.failure(.timedOut(command: "sync now")), "Couldn\u{2019}t sync. Try again.", false),
            (.failure(.unreadableOutput(exitCode: 1, stderr: "killed")), "Couldn\u{2019}t sync. Try again.", true),
            (.failure(.launchFailed("no helper")), "Couldn\u{2019}t sync. Try again.", true),
        ]
        for (result, text, hasDetail) in cases {
            let r = try Rig(status: "status-user-agent-signed-in.json")
            defer { cleanUp(r.folder) }
            await r.app.start()
            r.attention([])
            await r.menu.reload()
            r.runner.syncNowResult = result
            await r.menu.syncNow()
            #expect(r.menu.statusLine == text, "\(result)")
            #expect(r.app.syncNotice?.text == text, "\(result)")
            #expect((r.app.syncNotice?.detail != nil) == hasDetail, "\(result)")
            #expect(r.app.syncNoticeVisible)
        }
    }

    @Test func theSyncLineNeverHidesASignInLine() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        r.runner.syncNowResult = .success(SyncNowResult(started: true, message: "ok"))
        let menu = r.menu
        var during = ""
        r.runner.onSyncNow = {
            // The sign-in ends while the sync runs.
            r.attention([], signIn: .ended)
            await menu.reload()
            during = menu.statusLine
        }
        await menu.syncNow()
        #expect(during == "Sign in again to keep syncing")
        r.runner.syncNowResult = .failure(.timedOut(command: "sync now"))
        r.runner.onSyncNow = nil
        #expect(menu.statusLine == "Sign in again to keep syncing")
    }

    @Test func aSuccessfulSyncMovesLastSyncAndShowsNoNotice() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        let early = ISO8601DateFormatter().string(from: Date(timeIntervalSince1970: 1_800_000_000 - 86_400))
        r.attention([], lastSync: early)
        await r.menu.reload()
        let before = try #require(r.app.lastSync)
        // A failure first leaves a notice; the next success removes it and the sync time moves.
        r.runner.syncNowResult = .failure(.timedOut(command: "sync now"))
        await r.menu.syncNow()
        #expect(r.app.syncNotice != nil)
        let later = ISO8601DateFormatter().string(from: Date(timeIntervalSince1970: 1_800_000_000 - 60))
        r.attention([], lastSync: later)
        r.runner.syncNowResult = .success(SyncNowResult(started: true, message: "ok"))
        await r.menu.syncNow()
        #expect(r.app.syncNotice == nil)
        #expect(try #require(r.app.lastSync) > before)
    }

    @Test func theNoticeShowsOneMaskedLineOfRunnerText() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        r.runner.syncNowResult = .failure(.unreadableOutput(
            exitCode: 1, stderr: "\nscenery: error: cannot read /Users/ada/Library/db\nstack trace line 2\n"))
        await r.menu.syncNow()
        #expect(r.app.syncNotice?.detail == "scenery: error: cannot read ~/Library/db")
    }

    @Test func theNoticeGoesWithTheSignInAndDoesNotComeBack() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(SignOutResult(schema: 1, signedOut: true, sessionRevoked: true,
                                                        daemonNotified: true, registry: devRegistry, message: "m",
                                                        exitCode: 0))
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        r.runner.syncNowResult = .failure(.timedOut(command: "sync now"))
        await r.menu.syncNow()
        #expect(r.app.syncNotice != nil)
        // The sign-in ends: the notice goes, and stays gone once signed in again.
        r.attention([], signIn: .ended)
        await r.menu.reload()
        #expect(r.app.syncNotice == nil)
        r.attention([], signIn: .ok)
        await r.menu.reload()
        #expect(r.app.syncNotice == nil && !r.app.syncNoticeVisible)
        // Sign out clears it too.
        r.attention([])
        await r.menu.reload()
        await r.menu.syncNow()
        #expect(r.app.syncNotice != nil)
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.app.signOut()
        #expect(r.app.syncNotice == nil)
    }

    @Test func tryAgainRunsSyncNowAgain() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        r.runner.syncNowResult = .failure(.timedOut(command: "sync now"))
        await r.menu.syncNow()
        r.runner.syncNowResult = .success(SyncNowResult(started: true, message: "ok"))
        r.app.retrySyncNow()
        await r.menu.settle()
        for _ in 0..<200 where r.app.syncNotice != nil { await Task.yield() }
        #expect(r.runner.calls.filter { $0 == .syncNow }.count == 2)
        #expect(r.app.syncNotice == nil)
    }

    @Test func moreThanFiveWaitingAddsANMoreLine() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention((1...8).map { held("skill:shared:s\($0)", "s\($0)") })
        await r.menu.reload()
        let kinds = r.menu.entries.map(\.kind)
        let more = try #require(r.menu.entries.first { $0.kind == .more })
        #expect(more.title == "More in Action needed: 3" && !more.enabled)
        #expect(kinds.firstIndex(of: .more) == (kinds.lastIndex(of: .tool) ?? -2) + 1)
        r.attention((1...6).map { held("skill:shared:s\($0)", "s\($0)") })
        await r.menu.reload()
        #expect(r.menu.entries.first { $0.kind == .more }?.title == "More in Action needed: 1")
        r.attention((1...5).map { held("skill:shared:s\($0)", "s\($0)") })
        await r.menu.reload()
        #expect(!r.menu.entries.contains { $0.kind == .more })
    }

    @Test func aLongNameTruncatesInTheMiddle() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        let long = "a-very-long-tool-name-that-would-push-the-status-word-off-the-menu"
        r.attention([held("skill:shared:\(long)", long)])
        await r.menu.reload()
        let line = try #require(r.menu.entries.first { $0.kind == .tool })
        #expect(line.title.count <= 30 && line.title.contains("\u{2026}"))
        #expect(line.title.hasPrefix("a-very-") && line.title.hasSuffix("menu"))
        #expect(line.item?.title == long, "the full name stays on the item")
    }

    @Test func dotFollowsActionNeeded() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", snapshot: try TeamsMarks.snapshot())
        defer { cleanUp(r.folder) }
        await r.app.start()
        #expect(r.app.needsYouCount == 2)
        #expect(r.menu.showsDot)
        #expect(r.menu.entries.contains { $0.kind == .needsYou && $0.title == "Action needed: 2" })
        let lines = r.menu.entries.filter { $0.kind == .tool }.map { "\($0.title) \($0.detail)" }
        #expect(lines == ["db-admin Held", "notes Held"])
        // The held rows resolved: no number, no dot, no lines.
        let done = try Rig(status: "status-user-agent-signed-in.json", snapshot: try TeamsMarks.snapshot(dropping: ["db-admin", "notes"]))
        defer { cleanUp(done.folder) }
        await done.app.start()
        #expect(done.app.needsYouCount == 0)
        #expect(!done.menu.showsDot)
        #expect(!done.menu.entries.contains { $0.kind == .tool })
    }

    /// The dot is not the runner's own attention list: an item the scan does not make Held leaves it off.
    @Test func dotIgnoresTheRunnersAttentionListWhenTheCountIsZero() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", snapshot: try TeamsMarks.snapshot(dropping: ["db-admin", "notes"]))
        defer { cleanUp(r.folder) }
        await r.app.start()
        #expect(!r.menu.showsDot)
        r.attention([], signIn: .ended)
        await r.menu.reload()
        #expect(r.menu.showsDot, "sign in again")
        r.attention([], signIn: .revoked)
        await r.menu.reload()
        #expect(r.menu.showsDot, "pair again")
        r.attention([], signIn: .ok)
        await r.menu.reload()
        #expect(!r.menu.showsDot)
    }

    @Test func iconIsTemplate() {
        #expect(MenuBarModel.iconIsTemplate)
    }

    @Test func toolLinesAreAtMostFive() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention((1...8).map { held("skill:shared:s\($0)", "s\($0)") })
        await r.menu.reload()
        #expect(r.menu.entries.filter { $0.kind == .tool }.count == 5)
        #expect(r.menu.entries.first { $0.kind == .needsYou }?.title == "Action needed: 8")
    }

    @Test func aToolLineOpensThatToolsPage() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", snapshot: try TeamsMarks.snapshot())
        defer { cleanUp(r.folder) }
        await r.app.start()
        let line = try #require(r.menu.entries.first { $0.kind == .tool && $0.title == "db-admin" })
        r.app.route = .welcome
        r.menu.open(try #require(line.item))
        await r.menu.settle()
        #expect(r.shown.count == 1)
        #expect(r.app.route == .results)
        #expect(r.app.detail?.name == "db-admin")
    }

    @Test func syncNowIsUnavailableSignedOutOrWithTheRunnerStopped() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        #expect(r.menu.syncNowEnabled && r.menu.syncNowUnavailableReason == nil)
        for (state, reason) in [(SignInState.ended, "Sign in again to keep syncing"),
                                (.revoked, "Pair this Mac again to keep syncing"),
                                (.locked, "The Mac's keychain is locked")] {
            r.attention([], signIn: state)
            await r.menu.reload()
            #expect(!r.menu.syncNowEnabled && r.menu.syncNowUnavailableReason == reason, "\(state)")
            let before = r.runner.calls.filter { $0 == .syncNow }.count
            await r.menu.syncNow()
            #expect(r.runner.calls.filter { $0 == .syncNow }.count == before, "\(state): nothing is asked")
        }
        r.runner.syncAttentionResult = .failure(.unreadableOutput(exitCode: 1, stderr: "x"))
        await r.menu.reload()
        #expect(!r.menu.syncNowEnabled && r.menu.syncNowUnavailableReason == "The runner isn't running")
        #expect(r.menu.entries.first { $0.kind == .syncNow }?.enabled == false)
    }

    @Test func syncNowTitleSaysSyncingWhileItRuns() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        r.runner.syncNowResult = .success(SyncNowResult(started: true, message: "ok"))
        let menu = r.menu
        var during = ""
        r.runner.onSyncNow = { during = menu.syncNowTitle }
        #expect(menu.syncNowTitle == "Sync now")
        await menu.syncNow()
        #expect(during == "Syncing…")
        #expect(menu.syncNowTitle == "Sync now")
    }
    @Test func hidden_in_free_mode() async throws {
        let r = try Rig(status: "status-none.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([held()])
        #expect(!r.menu.visible)
        await r.menu.reload()
        r.menu.startObserving()
        r.observer.fire()
        await r.menu.settle()
        #expect(r.attentionCalls == 0, "free mode asks the runner nothing")
        #expect(r.observer.starts == 0, "and listens for nothing")
        #expect(!r.menu.showsDot)
        #expect(r.menu.items.isEmpty)
    }

    @Test func visible_in_teams_mode() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        #expect(r.menu.visible == r.app.isTeamsMode)
        #expect(r.menu.visible)
    }

    /// The window's automatic rescan hears the same notification the menu does (one listener).
    @Test func each_runner_change_also_reaches_the_window_rescan_hook() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        final class Count { var n = 0 }
        let heard = Count()
        r.menu.onRunnerChange = { heard.n += 1 }
        r.menu.startObserving()
        r.observer.fire()
        r.observer.fire()
        await r.menu.settle()
        #expect(heard.n == 2)
        #expect(r.observer.starts == 1)
    }

    @Test func dot_when_any_item_needs_the_user() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        #expect(!r.menu.showsDot)
        r.attention([held()])
        await r.menu.reload()
        #expect(r.menu.showsDot)
        #expect(r.menu.items.map(\.title) == ["Action needed: 1"])
    }

    @Test func dot_when_sign_in_is_unreadable() async throws {
        for state in [SignInState.unreadable, .missing, .ended, .locked] {
            let r = try Rig(status: "status-user-agent-signed-in.json")
            defer { cleanUp(r.folder) }
            await r.app.start()
            r.attention([], signIn: state)
            await r.menu.reload()
            // The dot is Action needed above zero, sign in again or pair again; a locked keychain is in the status line.
            #expect(r.menu.showsDot == (state != .locked), "\(state)")
            // One actionable line (a locked keychain has nothing to click: the status line says it).
            #expect(r.menu.items.map(\.title) == (state == .locked ? [] : ["Sign in again…"]), "\(state)")
        }
        // The runner cannot be read at all: the dot, and the line says so.
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.runner.syncAttentionResult = .failure(.unreadableOutput(exitCode: 1, stderr: "locked"))
        await r.menu.reload()
        #expect(!r.menu.showsDot, "the dot is the sidebar's number plus sign-in; the status line says the runner is down")
        #expect(r.menu.statusLine == "The runner isn't running")
    }

    /// IT revoked this Mac: the dot, the status line and one item that opens Settings (which offers the pairing).
    @Test func a_revoked_mac_gets_the_dot_and_the_pair_item() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([], signIn: .revoked)
        await r.menu.reload()
        #expect(r.menu.showsDot)
        #expect(r.menu.statusLine == "Pair this Mac again to keep syncing")
        #expect(r.menu.items.map(\.title) == ["Pair this Mac again…"])
        #expect(r.menu.items.first?.action == .settings)
    }

    /// IT revoked this Mac while the app is open: the menu's read sees it and the window and Settings follow.
    @Test func a_revoke_while_open_reaches_the_window_through_the_menus_read() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json",
                        record: EnableRecord(agentExisted: false, completed: true))
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([], signIn: .ok)
        r.menu.startObserving()
        await r.menu.settle()
        r.handover.statusResult = .success(try Fixtures.status("status-user-agent-sign-in-revoked.json"))
        r.attention([], signIn: .revoked)
        r.observer.fire()
        await r.menu.settle()
        #expect(r.app.status?.signIn == .revoked)
        #expect(r.app.signInNotice?.text == Copy.text(.signInNoticeRevoked))
        #expect(r.app.runnerSection?.pairAgainVisible == true)
        #expect(r.app.runnerSection?.signInAgainVisible == false)
        #expect(r.menu.visible && r.app.isTeamsMode)
        #expect(!r.handover.calls.contains(.removeAgent))
    }

    /// The server ended the session while the app is open: the menu's read (on the runner's notification) sees
    /// it, and the window's notice and Settings follow because the status is read again. The Mac stays on Teams
    /// with its menu bar item. A read that agrees with the status reads nothing more.
    @Test func a_session_ended_while_open_reaches_the_window_through_the_menus_read() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json",
                        record: EnableRecord(agentExisted: false, completed: true))
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([], signIn: .ok)
        r.menu.startObserving()
        await r.menu.settle()
        let statusReads = r.handover.calls.filter { $0 == .status }.count
        #expect(r.app.signInNotice == nil)

        r.handover.statusResult = .success(try Fixtures.status("status-user-agent-sign-in-ended.json"))
        r.attention([], signIn: .ended)
        r.observer.fire()
        await r.menu.settle()
        #expect(r.handover.calls.filter { $0 == .status }.count == statusReads + 1)
        #expect(r.app.status?.signIn == .ended)
        #expect(r.app.signInNotice?.text == Copy.text(.signInNoticeEnded))
        #expect(r.app.runnerSection?.signInAgainVisible == true)
        #expect(r.menu.visible && r.app.isTeamsMode)
        #expect(r.menu.showsDot)
        #expect(r.menu.items.map(\.title) == ["Sign in again…"])
        #expect(!r.handover.calls.contains(.removeAgent))

        // Nothing new: no further status read.
        r.observer.fire()
        await r.menu.settle()
        #expect(r.handover.calls.filter { $0 == .status }.count == statusReads + 1)
    }

    @Test func status_line_for_each_sign_in_state() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        func line(_ s: SignInState, _ last: String? = nil) async -> String {
            r.attention([], signIn: s, lastSync: last)
            await r.menu.reload()
            return r.menu.statusLine
        }
        #expect(await line(.unreadable) == "Sign in again to keep syncing")
        #expect(await line(.missing) == "Sign in again to keep syncing")
        #expect(await line(.ended) == "Sign in again to keep syncing")
        #expect(await line(.revoked) == "Pair this Mac again to keep syncing")
        #expect(await line(.locked) == "The Mac's keychain is locked")
        #expect(await line(.ok) == "Not synced yet")
        // 2027-01-15T08:00:00Z is 1_800_000_000 - 3 minutes: "3 minutes ago".
        let when = ISO8601DateFormatter().string(from: Date(timeIntervalSince1970: 1_800_000_000 - 180))
        let synced = await line(.ok, when)
        #expect(synced.hasPrefix("Synced "))
        #expect(synced.contains("3 minutes ago"))
    }

    @Test func reload_on_notification_not_on_a_timer() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        r.menu.startObserving()
        #expect(r.observer.starts == 1)
        await r.menu.settle()
        let afterFirst = r.attentionCalls
        #expect(afterFirst == 1, "once when the item first appears")
        for _ in 0..<20 { await Task.yield() }
        #expect(r.attentionCalls == afterFirst, "nothing runs by itself")
        r.observer.fire()
        await r.menu.settle()
        #expect(r.attentionCalls == afterFirst + 1, "one read per notification")
        r.observer.fire()
        await r.menu.settle()
        #expect(r.attentionCalls == afterFirst + 2)
    }

    @Test func notifications_while_reading_are_coalesced_into_one_more() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        r.menu.startObserving()
        await r.menu.settle()
        let base = r.attentionCalls
        // Five notifications arrive while a read is running: one more read follows, not five.
        var fired = false
        let observer = r.observer
        r.runner.onSyncAttention = {
            guard !fired else { return }
            fired = true
            for _ in 0..<5 { observer.fire() }
        }
        observer.fire()
        await r.menu.settle()
        #expect(r.attentionCalls == base + 2)
    }

    @Test func stopping_stops_listening() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        r.menu.startObserving()
        r.menu.stopObserving()
        #expect(r.observer.stops == 1)
        r.observer.fire()
        await r.menu.settle()
        #expect(r.attentionCalls == 1, "only the first read at appearance")
    }

    @Test func opening_needs_you_shows_the_filtered_list() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let id = try #require(r.app.saved?.snapshot.inventory.items.first { $0.kind == .skill }?.id)
        r.attention([held(id, "notes")])
        await r.menu.reload()
        r.app.route = .welcome
        r.menu.open(try #require(r.menu.items.first))
        await r.menu.settle()
        #expect(r.shown.count == 1, "the window comes to the front")
        #expect(r.app.route == .results)
        #expect(r.app.sidebarTarget == .category(.needsYou))
        #expect(r.app.detailItemID == nil)
    }

    @Test func opening_needs_you_from_a_screen_with_no_results_list_puts_the_window_on_the_list() async throws {
        for route in [Route.welcome, .enableSync, .restoreReport] {
            let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
            defer { cleanUp(r.folder) }
            await r.app.start()
            let id = try #require(r.app.saved?.snapshot.inventory.items.first { $0.kind == .skill }?.id)
            r.attention([held(id, "notes")])
            await r.menu.reload()
            r.app.route = route
            r.menu.open(try #require(r.menu.items.first))
            await r.menu.settle()
            #expect(r.shown.count == 1, "\(route)")
            #expect(r.app.route == .results, "\(route)")
            #expect(r.app.sidebarTarget == .category(.needsYou), "\(route)")
            // The sign-in line gets there too.
            r.app.route = route
            var opened = 0
            r.app.onOpenSettings = { opened += 1 }
            r.menu.open(MenuItem(id: "sign-in", title: "", action: .settings))
            await r.menu.settle()
            #expect(opened == 1, "\(route)")
        }
    }

    @Test func opening_needs_you_with_no_saved_scan_rescans_and_leaves_the_window_if_nothing_comes() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        r.runner.inventoryResult = .failure(.launchFailed("no"))
        await r.app.start()
        r.attention([held("skill:shared:notes", "notes")])
        await r.menu.reload()
        r.app.route = .welcome
        r.menu.open(try #require(r.menu.items.first))
        await r.menu.settle()
        #expect(r.runner.calls.contains(.inventory))
        #expect(r.app.saved == nil && r.app.route == .welcome)
        #expect(r.shown.count == 1)
    }

    @Test func opening_needs_you_never_interrupts_a_running_enable_sign_in() async throws {
        let r = try Rig(status: "status-none.json", scan: true)
        defer { cleanUp(r.folder) }
        let handle = BlockingSignIn()
        r.handover.signInHandle = { handle }
        await r.app.start()
        r.app.openEnable()
        let enable = try #require(r.app.enable)
        let run = Task { await enable.signIn() }
        for _ in 0..<500 where !enable.isRunning { await Task.yield() }
        #expect(enable.isRunning)
        r.menu.open(MenuItem(id: "needs-you", title: "", action: .needsYou))
        await r.menu.settle()
        #expect(r.shown.count == 1, "the window still comes to the front")
        #expect(r.app.route == .enableSync && r.app.enable === enable && enable.isRunning)
        #expect(r.app.sidebarSelection == .all)
        handle.cancel()
        await run.value
    }

    @Test func opening_needs_you_with_no_saved_scan_rescans_first() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        let okScan = r.runner.inventoryResult
        r.runner.inventoryResult = .failure(.launchFailed("no"))
        await r.app.start()
        await r.app.launchScanTask?.value
        r.runner.inventoryResult = okScan
        #expect(r.app.saved == nil)
        let id = try Fixtures.inventory("inventory-unmanaged.json").items.first { $0.kind == .skill }!.id
        r.attention([held(id)])
        await r.menu.reload()
        r.menu.open(try #require(r.menu.items.first))
        await r.menu.settle()
        #expect(r.runner.calls.contains(.inventory))
        #expect(r.app.route == .results)
        #expect(r.app.sidebarTarget == .category(.needsYou))
    }

    @Test func a_sign_in_problem_opens_settings() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([], signIn: .unreadable)
        await r.menu.reload()
        var opened = 0
        r.app.onOpenSettings = { opened += 1 }
        r.menu.open(try #require(r.menu.items.first))
        await r.menu.settle()
        #expect(r.shown.count == 1)
        #expect(opened == 1)
    }

    @Test func sync_now_calls_the_runner_once() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        r.runner.syncNowResult = .success(SyncNowResult(started: true, message: "Sync started."))
        await r.menu.syncNow()
        #expect(r.runner.calls.filter { $0 == .syncNow }.count == 1)
        #expect(!r.menu.syncing)
        #expect(r.menu.syncNowEnabled)
    }

    @Test func sync_now_when_the_runner_is_not_running_says_so_until_the_next_reload() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        r.runner.syncNowResult = .success(SyncNowResult(started: false, message: "The runner is not running."))
        await r.menu.syncNow()
        #expect(r.menu.statusLine == "The runner isn't running")
        await r.menu.reload()
        #expect(r.menu.statusLine == "Not synced yet")
    }

    @Test func sync_now_is_disabled_while_one_is_in_flight() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        r.runner.syncNowResult = .success(SyncNowResult(started: true, message: "ok"))
        let menu = r.menu
        var duringEnabled: Bool?
        var duringLine: String?
        r.runner.onSyncNow = {
            duringEnabled = menu.syncNowEnabled
            duringLine = menu.statusLine
            await menu.syncNow()  // a second tap: ignored
        }
        await menu.syncNow()
        #expect(r.runner.calls.filter { $0 == .syncNow }.count == 1)
        #expect(duringEnabled == false)
        #expect(duringLine == "Syncing…")
        #expect(menu.syncNowEnabled)
    }

    @Test func many_items_are_still_one_line_with_the_count() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention((1...11).map { held("skill:shared:s\($0)", "s\($0)") })
        await r.menu.reload()
        #expect(r.menu.items.map(\.title) == ["Action needed: 11"])
    }

    @Test func the_two_copies_of_one_tool_count_once() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([held("skill:claude-code:notes"), held("skill:shared:notes")])
        await r.menu.reload()
        #expect(r.menu.items.map(\.title) == ["Action needed: 1"])
    }

    @Test func menu_layout_is_in_the_documented_order() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([held()])
        await r.menu.reload()
        let kinds = r.menu.entries.map(\.kind)
        #expect(kinds == [.status, .separator, .needsYou, .tool, .separator, .syncNow, .openScenery, .openPortal,
                          .separator, .quit])
        let line = try #require(r.menu.entries.first { $0.kind == .needsYou })
        #expect(line.title == "Action needed: 1" && line.enabled && line.item?.action == .needsYou)
        #expect(r.menu.entries.first { $0.kind == .quit }?.title == "Quit Scenery")
        #expect(r.menu.entries.first { $0.kind == .quit }?.keyEquivalent == "q")
        #expect(r.menu.entries.first { $0.kind == .openScenery }?.keyEquivalent == "o")
        r.attention([])
        await r.menu.reload()
        #expect(r.menu.entries.map(\.kind) == [.status, .separator, .needsYou, .separator, .syncNow, .openScenery,
                                                .openPortal, .separator, .quit])
        let none = try #require(r.menu.entries.first { $0.kind == .needsYou })
        #expect(none.title == "No action needed" && !none.enabled && none.item == nil)
        #expect(r.menu.items.isEmpty)
    }

    @Test func a_sign_in_line_stays_above_needs_you() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([held()], signIn: .unreadable)
        await r.menu.reload()
        #expect(r.menu.entries.map(\.kind) == [.status, .separator, .item, .needsYou, .tool, .separator, .syncNow,
                                                .openScenery, .openPortal, .separator, .quit])
        #expect(r.menu.items.map(\.title) == ["Sign in again…", "Action needed: 1"])
    }

    /// The menu's N and the sidebar row's count are one number, from the same fixtures the runner contract records.
    @Test func menu_count_and_sidebar_count_agree_on_the_teams_fixtures() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        _ = try ScanStore(folder: r.folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let report = try RunnerJSON.decoder().decode(SyncAttentionReport.self, from: Fixtures.data("sync-attention.json"))
        let app = AppModel(runner: r.runner, scans: ScanStore(folder: r.folder), appState: AppStateStore(folder: r.folder),
                           handover: r.handover)
        await app.start()
        let menu = MenuBarModel(app: app, runner: r.runner, observer: r.observer, showWindow: {})
        r.runner.syncAttentionResult = .success(report)
        await menu.reload()
        // Two held copies of "notes" are one tool. "parked" (Turned off) and a blocked tool (Revoked) are in All tools
        // with their words but do not wait on the user, so they are not counted.
        let inventory = try #require(app.saved?.snapshot.inventory)
        let blocked = Set(inventory.items.filter { $0.sync?.state == .blocked }.map(\.name))
        let expected = ["notes"]
        #expect(app.needsYouCount == expected.count)
        #expect(menu.items.map(\.title) == ["Action needed: \(expected.count)"])
        let rows = ResultsSections.rows(inventory, category: .all, managementAllowed: false, teamsMode: true)
        #expect(Set(rows.map(\.name)).isSuperset(of: ["notes", "parked"]))
        #expect(app.actionNeededRows.first { $0.name == "notes" }?.ids == ["skill:claude-code:notes", "skill:shared:notes"],
                "every copy stays in the row")
        // The Action needed list shows the same tools, each with its why and one button; critical first.
        #expect(app.actionNeededRows.map(\.name) == expected)
        #expect(!app.actionNeededRows.contains { blocked.contains($0.name) || $0.name == "parked" })
        #expect(app.actionNeededRows.filter { !blocked.contains($0.name) }.allSatisfy { $0.why.tone == .cue && $0.button != nil })
        // The runner lists nothing any more, but the marks still show alerts: the list agrees with the marks.
        app.selectSidebar(.category(.needsYou))
        #expect(app.sidebarSelection == .needsYou)
        r.runner.syncAttentionResult = .success(SyncAttentionReport(signIn: .ok, lastSync: nil, items: []))
        await menu.reload()
        #expect(app.needsYouCount == expected.count)
        // A scan where nothing alerts: the row stays (always there) and shows an empty list.
        let calm = Inventory(schema: inventory.schema, runnerVersion: inventory.runnerVersion,
                             scannedAt: inventory.scannedAt,
                             items: inventory.items.filter { !RowMark.teams($0.sync).isAlert })
        app.adopt(InventorySnapshot(inventory: calm, raw: Data()))
        await menu.reload()
        #expect(app.needsYouCount == 0 && app.actionNeededRows.isEmpty)
        #expect(app.sidebarSelection == .needsYou)
        #expect(menu.entries.first { $0.kind == .needsYou }?.title == "No action needed")
    }

    @Test func accessibility_label_carries_the_dot_in_words() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([])
        await r.menu.reload()
        #expect(r.menu.accessibilityLabel == "Scenery")
        r.attention([held()])
        await r.menu.reload()
        #expect(r.menu.accessibilityLabel == "Scenery, needs your attention")
    }

    @Test func the_portal_item_opens_the_portal_home() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        var opened: [URL] = []
        let app = AppModel(runner: r.runner, scans: ScanStore(folder: r.folder), appState: AppStateStore(folder: r.folder),
                           handover: r.handover, urlOpener: { opened.append($0) })
        await app.start()
        let menu = MenuBarModel(app: app, runner: r.runner, observer: r.observer, showWindow: {})
        menu.openPortal()
        #expect(opened.count == 1)
        #expect(opened.first?.path.hasSuffix("/portal/home") == true)
    }

    @Test func clicking_while_busy_waits_for_idle_then_shows_the_page() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let id = try #require(r.app.saved?.snapshot.inventory.items.first { $0.kind == .skill }?.id)
        r.attention([held(id, "notes")])
        await r.menu.reload()
        r.app.isBusy = true
        r.menu.open(try #require(r.menu.items.first))
        for _ in 0..<20 { await Task.yield() }
        #expect(r.app.sidebarSelection == .all, "nothing navigates in the middle of a run")
        r.app.isBusy = false
        await r.menu.settle()
        #expect(r.app.sidebarSelection == .needsYou)
        _ = id
    }

    /// The menu's two clickable lines: "Action needed: N" and the sign-in line (two different pages).
    private func twoClicks(_ r: Rig) async throws -> (MenuItem, MenuItem) {
        let id = try #require(r.app.saved?.snapshot.inventory.items.first { $0.kind == .skill }?.id)
        r.attention([held(id, "alpha")], signIn: .unreadable)
        await r.menu.reload()
        let items = r.menu.items
        try #require(items.count == 2)
        return (items[1], items[0])
    }

    @Test func two_clicks_while_busy_open_the_last_one() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let (first, second) = try await twoClicks(r)
        var opened = 0
        r.app.onOpenSettings = { opened += 1 }
        r.app.isBusy = true
        r.menu.open(first)
        r.menu.open(second)
        #expect(r.menu.idleWaiters.count == 2)
        r.app.isBusy = false
        await r.menu.settle()
        #expect(opened == 1 && r.app.sidebarSelection == .all, "only the latest click navigates")
        #expect(r.shown.count == 2, "each click still brings the window forward")
        #expect(r.menu.idleWaiters.allSatisfy { $0.endCount == 1 && $0.continuationResumes <= 1 && !$0.subscribed })
    }

    @Test func a_pending_open_fires_after_a_run_that_changes_the_route() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let (first, _) = try await twoClicks(r)
        r.app.route = .welcome
        // The click arrives while a scan runs from Welcome; the scan ends by routing to the results.
        r.runner.onInventory = { r.menu.open(first) }
        await r.app.scan()
        #expect(r.app.route == .results)
        await r.menu.settle()
        #expect(r.app.sidebarTarget == .category(.needsYou), "the page the user asked for opens when the run ends")
    }

    @Test func a_superseding_click_does_not_cancel_the_rescan() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        let okScan = r.runner.inventoryResult
        r.runner.inventoryResult = .failure(.launchFailed("no"))
        await r.app.start()
        await r.app.launchScanTask?.value
        r.runner.inventoryResult = okScan
        #expect(r.app.saved == nil)
        let id = try #require(try Fixtures.inventory("inventory-unmanaged.json").items.first { $0.kind == .skill }?.id)
        r.attention([held(id, "alpha")], signIn: .unreadable)
        await r.menu.reload()
        let (first, second) = (r.menu.items[1], r.menu.items[0])
        var opened = 0
        r.app.onOpenSettings = { opened += 1 }
        // While the first click's rescan is running, a second click replaces it.
        r.runner.onInventory = { r.menu.open(second) }
        r.menu.open(first)
        await r.menu.settle()
        await r.menu.settle()
        #expect(!r.runner.inventoryObservedCancellation, "the rescan is not cancelled with the navigation")
        #expect(r.app.error == nil)
        #expect(r.runner.calls.filter { $0 == .inventory }.count == 2, "the failed launch scan, then one rescan")
        #expect(opened == 1, "the newer click decides the page")
    }

    @Test func a_pending_open_is_dropped_when_the_item_goes_away() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let (first, _) = try await twoClicks(r)
        r.menu.startObserving()
        r.app.isBusy = true
        r.menu.open(first)
        r.menu.stopObserving()
        r.app.isBusy = false
        await r.menu.settle()
        #expect(r.app.sidebarSelection == .all)
        #expect(r.menu.idleWaiters.allSatisfy { $0.endCount == 1 && $0.continuationResumes <= 1 && !$0.subscribed })
    }

    @Test func a_pending_open_waits_through_chained_work() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let (first, _) = try await twoClicks(r)
        r.app.isBusy = true
        r.menu.open(first)
        // One step ends and the next begins in the same turn: the model is never idle. Wait until the click has
        // noticed (it starts a second wait), without sleeping.
        await withCheckedContinuation { (c: CheckedContinuation<Void, Never>) in
            var resumed = false
            r.menu.onIdleWaiterCreated = { count in
                if count == 2, !resumed { resumed = true; c.resume() }
            }
            r.app.isBusy = false
            r.app.isBusy = true
        }
        #expect(r.app.sidebarSelection == .all, "still mid-run")
        r.app.isBusy = false
        await r.menu.settle()
        #expect(r.app.sidebarSelection == .needsYou)
        #expect(r.menu.idleWaiters.count == 2, "it waited a second time")
        #expect(r.menu.idleWaiters.allSatisfy { $0.endCount == 1 && $0.continuationResumes <= 1 && !$0.subscribed })
    }

    @Test func a_cancelled_pending_open_leaks_nothing() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        let (first, second) = try await twoClicks(r)
        var opened = 0
        r.app.onOpenSettings = { opened += 1 }
        r.app.isBusy = true
        r.menu.open(first)
        #expect(r.menu.idleWaiters.count == 1)
        r.menu.open(second)  // cancels the first while it is waiting
        await Task.yield()
        let firstWaiter = try #require(r.menu.idleWaiters.first)
        #expect(firstWaiter.endCount == 1, "ended by the cancellation, once")
        #expect(!firstWaiter.subscribed, "and its subscription is gone")
        r.app.isBusy = false
        await r.menu.settle()
        #expect(r.menu.idleWaiters.allSatisfy { $0.endCount == 1 && $0.continuationResumes <= 1 && !$0.subscribed })
    }

    @Test func a_login_launch_that_finds_the_mac_signed_out_still_cleans_up_first() async throws {
        // `model.start()` (SceneryApp.swift: awaited before the launch outcome is applied) runs the leftover
        // cleanup, so the quiet quit never skips removing the app's own agent.
        let r = try Rig(status: "status-user-agent-not-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.app.start()
        #expect(r.handover.calls.contains(.removeAgent))
        #expect(r.records.load() == nil)
        #expect(AppLifecyclePolicy.launchOutcome(launchedAsLoginItem: true, isTeamsMode: r.app.isTeamsMode,
                                                 statusKnown: r.app.runnerStatusKnown) == .turnOffAndQuit)
    }

    @Test func the_synced_text_is_computed_when_the_menu_is_built() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        final class Clock { var now = Date(timeIntervalSince1970: 1_800_000_000) }
        let clock = Clock()
        let menu = MenuBarModel(app: r.app, runner: r.runner, observer: r.observer, now: { clock.now },
                                locale: Locale(identifier: "en_US"), showWindow: {})
        let when = ISO8601DateFormatter().string(from: clock.now.addingTimeInterval(-180))
        r.attention([], lastSync: when)
        await menu.reload()
        #expect(menu.statusLine.contains("3 minutes ago"))
        clock.now = clock.now.addingTimeInterval(3600)
        #expect(menu.entries.first?.title.contains("1 hour ago") == true, "no new read needed")
    }

    @Test func restore_turns_the_login_item_off() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", scan: true)
        defer { cleanUp(r.folder) }
        await r.app.start()
        #expect(r.app.restoreOnFullRunnerVisible)
        await r.app.runFullRunnerRestore()
        #expect(r.loginItem.calls == [false])
    }

    // MARK: Login item

    @Test func sign_out_turns_the_login_item_off() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(SignOutResult(schema: 1, signedOut: true, sessionRevoked: true,
                                                        daemonNotified: true, registry: devRegistry, message: "m",
                                                        exitCode: 0))
        r.handover.statusAfterRemove = try Fixtures.status("status-none.json")
        await r.app.start()
        await r.app.signOut()
        #expect(r.loginItem.calls == [false])
        #expect(!r.menu.visible, "and the menu bar item goes with Teams mode")
    }

    /// Carried from the Task 12 review: a runner remains after sign-out and no scan is saved, so the list scans
    /// (the same call the launch path makes) rather than showing the first-scan page with nothing running.
    @Test func sign_out_with_a_runner_left_and_no_saved_scan_starts_the_scan() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        let okScan = r.runner.inventoryResult
        r.runner.inventoryResult = .failure(.launchFailed("no"))
        r.runner.signOutResult = .success(SignOutResult(schema: 1, signedOut: true, sessionRevoked: true,
                                                        daemonNotified: true, registry: devRegistry, message: "m",
                                                        exitCode: 0))
        // The app's own agent is removed, but a runner is still on this Mac (the status still names one).
        r.handover.statusAfterRemove = try Fixtures.status("status-user-agent-signed-in.json")
        await r.app.start()
        #expect(r.app.saved == nil)
        r.runner.inventoryResult = okScan
        let before = r.runner.calls.filter { $0 == .inventory }.count
        await r.app.signOut()
        #expect(r.app.route == .results, "the status still names a runner")
        #expect(r.runner.calls.filter { $0 == .inventory }.count == before + 1, "sign-out scans")
        #expect(r.app.saved != nil && !r.app.isBusy)
    }

    @Test func a_failed_sign_out_leaves_the_login_item_alone() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json", record: EnableRecord(agentExisted: false))
        defer { cleanUp(r.folder) }
        r.runner.signOutResult = .success(SignOutResult(schema: 1, signedOut: false, sessionRevoked: false,
                                                        daemonNotified: false, registry: devRegistry, message: "m",
                                                        exitCode: 1))
        await r.app.start()
        await r.app.signOut()
        #expect(r.loginItem.calls.isEmpty)
        #expect(r.menu.visible)
    }

    @Test func sign_in_success_turns_the_login_item_on_and_free_mode_never_does() async throws {
        let r = try Rig(status: "status-free-mode.json", scan: true)
        defer { cleanUp(r.folder) }
        r.handover.statusAfterSignIn = try Fixtures.status("status-user-agent-signed-in.json")
        await r.app.start()
        #expect(r.loginItem.calls.isEmpty, "launching in free mode registers nothing")
        r.app.openEnable()
        await r.app.signInForSync()
        #expect(r.loginItem.calls == [true])
        #expect(r.menu.visible)
    }

    @Test func a_failed_sign_in_registers_nothing() async throws {
        let r = try Rig(status: "status-free-mode.json", scan: true)
        defer { cleanUp(r.folder) }
        r.handover.signInExit = 1
        await r.app.start()
        r.app.openEnable()
        await r.app.signInForSync()
        #expect(r.loginItem.calls.isEmpty)
    }

    @Test func no_login_item_at_all_by_default() {
        // The production default for the model is a no-op.
        NoLoginItem().set(true)
    }

    // MARK: The last sync follows every read of the runner

    private func status(lastSync: String) throws -> RunnerStatus {
        let text = String(decoding: try Fixtures.data("status-user-agent-signed-in.json"), as: UTF8.self)
            .replacingOccurrences(of: "2026-12-02T14:02:00+00:00", with: lastSync)
        return try RunnerJSON.decoder().decode(RunnerStatus.self, from: Data(text.utf8))
    }

    @Test func the_launch_status_sets_the_last_sync_before_any_menu_read() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        #expect(r.app.lastSync == RunnerJSON.parseDate("2026-12-02T14:02:00+00:00"))
    }

    @Test func a_later_status_read_moves_the_last_sync_without_a_notification() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.handover.statusResult = .success(try status(lastSync: "2026-12-18T20:00:00+00:00"))
        await r.app.refreshStatus()
        #expect(r.app.lastSync == RunnerJSON.parseDate("2026-12-18T20:00:00+00:00"))
    }

    @Test func the_status_after_connecting_sets_the_last_sync() async throws {
        let r = try Rig(status: "status-free-mode.json", scan: true)
        defer { cleanUp(r.folder) }
        r.handover.statusAfterSignIn = try status(lastSync: "2026-12-18T20:00:00+00:00")
        await r.app.start()
        #expect(r.app.lastSync == nil)
        r.app.openEnable()
        await r.app.signInForSync()
        #expect(r.app.lastSync == RunnerJSON.parseDate("2026-12-18T20:00:00+00:00"))
    }

    @Test func the_window_coming_to_the_front_reads_the_runner_again_in_teams_mode_only() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        r.attention([], lastSync: "2026-12-10T10:00:00Z")
        r.menu.startObserving()
        await r.menu.settle()
        let reads = r.attentionCalls
        // The runner synced since, and said nothing: only the read shows it.
        r.attention([], lastSync: "2026-12-18T20:00:00Z")
        r.menu.windowCameToFront()
        await r.menu.settle()
        #expect(r.attentionCalls == reads + 1)
        #expect(r.app.lastSync == RunnerJSON.parseDate("2026-12-18T20:00:00Z"))

        let free = try Rig(status: "status-free-mode.json")
        defer { cleanUp(free.folder) }
        await free.app.start()
        free.menu.windowCameToFront()
        await free.menu.settle()
        #expect(free.attentionCalls == 0)
    }

    // MARK: The Runner pane's Last sync row is the window subtitle's value

    @Test func the_runner_pane_last_sync_follows_the_model_not_the_launch_status_snapshot() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        // The launch status said 2026-12-02. A sync since moved the model's time (the menu bar read), and the status
        // snapshot was not re-read: the row must show the model's time, like the subtitle.
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        r.app.setLastSync(now.addingTimeInterval(-24))
        func row() -> String? { r.app.runnerSection(at: now)?.rows.first { $0.label == "Last sync" }?.value }
        #expect(row() == "just now")
        r.app.setLastSync(now.addingTimeInterval(-132))
        #expect(row() == "2 minutes ago")
        #expect(row() == ResultsModel.agoText(r.app.lastSync, now: now))
    }

    @Test func the_runner_pane_last_sync_keeps_counting_as_the_clock_moves() async throws {
        let r = try Rig(status: "status-user-agent-signed-in.json")
        defer { cleanUp(r.folder) }
        await r.app.start()
        let t0 = Date(timeIntervalSince1970: 1_800_000_000)
        r.app.setLastSync(t0)
        func row(_ later: TimeInterval) -> String? {
            r.app.runnerSection(at: t0.addingTimeInterval(later))?.rows.first { $0.label == "Last sync" }?.value
        }
        #expect(row(30) == "just now")
        #expect(row(150)?.contains("2 minutes ago") == true)
        #expect(row(3_600 * 3)?.contains("3 hours ago") == true)
    }
}
