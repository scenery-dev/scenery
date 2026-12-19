import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct ChooseCopyTests {
    final class Revealed: @unchecked Sendable { var urls: [URL] = [] }

    private let pair = ["skill:claude-code:notes", "skill:shared:notes"]

    private func model(_ folder: AppFolder, _ f: FakeRunnerClient, revealed: Revealed = Revealed(),
                       dates: [String: Date] = [:], extraCopy: Bool = false, syncedCanonical: Bool = false,
                       handover: FakeHandoverClient? = nil) async throws -> AppModel {
        var raw = try Fixtures.data("inventory-teams.json")
        if syncedCanonical {
            // The shared copy of notes is the user's own synced skill; only the Claude Code copy is held.
            var object = try #require(try JSONSerialization.jsonObject(with: raw) as? [String: Any])
            var items = try #require(object["items"] as? [[String: Any]])
            let i = try #require(items.firstIndex { $0["id"] as? String == "skill:shared:notes" })
            items[i]["sync"] = ["state": "synced", "own": true, "skill_id": "sk-notes"]
            object["items"] = items
            raw = try JSONSerialization.data(withJSONObject: object)
        }
        if extraCopy {
            // A third copy of notes, in Cursor, cloned from the Claude Code one.
            var object = try #require(try JSONSerialization.jsonObject(with: raw) as? [String: Any])
            var items = try #require(object["items"] as? [[String: Any]])
            var third = try #require(items.first { $0["id"] as? String == "skill:claude-code:notes" })
            third["id"] = "skill:cursor:notes"; third["client"] = "cursor"; third["path"] = "~/.cursor/skills/notes"
            items.append(third)
            object["items"] = items
            raw = try JSONSerialization.data(withJSONObject: object)
        }
        let inventory = try RunnerJSON.decoder().decode(Inventory.self, from: raw)
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inventory, raw: raw))
        if extraCopy { f.inventoryResult = .success(InventorySnapshot(inventory: inventory, raw: raw)) }
        let h = try handover ?? FakeHandoverClient(status: .success(try status(running: true)))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         copyModified: { dates[$0.path] }, revealCopy: { revealed.urls.append($0) }, pathExists: { _ in true })
        await m.start()
        return m
    }

    private func fake(_ choose: String? = "sync-choose.json") throws -> FakeRunnerClient {
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        if let choose { f.chooseCopyResult = .success(try Fixtures.syncChoose(choose)) }
        return f
    }

    private func presented(_ m: AppModel) -> ChooseCopyPresentation? {
        if case .chooseCopy(let p)? = m.presentations.current?.presentation { return p }
        return nil
    }

    @Test func sheet_lists_each_differing_copy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let when = Date(timeIntervalSince1970: 1_700_000_000)
        let m = try await model(folder, try fake(), dates: ["/Users/ada/.claude/skills/notes": when])
        m.requestChooseCopy(pair.reversed())
        let p = try #require(presented(m))
        #expect(p.name == "notes")
        #expect(p.copies == [
            .init(id: "skill:claude-code:notes", client: "Claude Code", path: "~/.claude/skills/notes", modified: when),
            .init(id: "skill:shared:notes", client: "Shared", path: "~/.agents/skills/notes", modified: nil)])
    }

    @Test func a_stray_beside_the_users_synced_copy_lists_both_and_says_which_one_syncs() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder, try fake(), syncedCanonical: true)
        _ = await m.perform(.chooseCopy, on: pair)
        let p = try #require(presented(m))
        #expect(p.copies.map(\.id) == pair)
        #expect(p.copies.map(\.synced) == [false, true])
        #expect(Copy.text(.chooseCopySynced) == "Scenery syncs this copy.")
    }

    /// Beside the user's own synced copy only that copy can be kept: the stray's card has no Keep button and
    /// says how to use it instead.
    @Test func a_mixed_pair_offers_keep_only_on_the_synced_copy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder, try fake(), syncedCanonical: true)
        _ = await m.perform(.chooseCopy, on: pair)
        let p = try #require(presented(m))
        #expect(p.isMixed)
        #expect(p.copies.map { p.canKeep($0) } == [false, true])
        #expect(Copy.text(.chooseCopyUseSynced) == "To use this copy instead, copy its files into the synced one.")
        // An all-held pair keeps Keep on every copy.
        let plain = ChooseCopyPresentation(name: "x", copies: [
            .init(id: "a", client: "A", path: "~/a", modified: nil), .init(id: "b", client: "B", path: "~/b", modified: nil)])
        #expect(!plain.isMixed && plain.copies.allSatisfy { plain.canKeep($0) })
    }

    @Test func keep_with_a_stray_id_in_a_mixed_pair_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let m = try await model(folder, f, syncedCanonical: true)
        _ = await m.perform(.chooseCopy, on: pair)
        let calls = f.calls
        await m.keepCopy("skill:claude-code:notes")
        #expect(f.calls == calls)
        #expect(presented(m) != nil, "the sheet stays")
    }

    @Test func keep_runs_sync_choose_then_rescans() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let m = try await model(folder, f)
        m.requestChooseCopy(pair)
        let before = f.calls.filter { $0 == .inventory }.count
        await m.keepCopy("skill:shared:notes")
        #expect(f.calls.contains(.chooseCopy("skill:shared:notes")))
        #expect(f.calls.filter { $0 == .inventory }.count == before + 1)
        #expect(presented(m) == nil)
        let note = try #require(m.actionMessage)
        #expect(note.contains("Shared") && note.contains("notes") && note.contains("backups"))
        #expect(note.contains("~/Library/Application Support/Scenery/restore-backups/TS/adopted/notes"))
        // The runner is running (status says so): no extra sentence, and the runner's free text is never shown.
        #expect(!note.contains("isn't running") && !note.contains("Kept ~/.agents") && !note.contains("pick it up"))
        #expect(m.lastSummary == nil)
    }

    private func stoppedStatus() throws -> RunnerStatus { try status(running: false) }

    private func status(running: Bool) throws -> RunnerStatus {
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        return RunnerStatus(schema: 1, presence: s.presence, signedIn: true, user: nil, org: nil, registry: s.registry,
                            daemonRunning: running, installKind: .userAgent, mdmManaged: false, managed: s.managed,
                            lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: .ok)
    }

    @Test func success_with_the_runner_not_running_says_it_finishes_when_it_starts() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(try status(running: true)))
        let m = try await model(folder, try fake(), handover: h)
        m.requestChooseCopy(pair)
        h.statusResult = .success(try stoppedStatus())
        await m.keepCopy("skill:shared:notes")
        let note = try #require(m.actionMessage)
        #expect(note.hasSuffix("The runner isn't running, so this finishes when it starts."))
        #expect(!note.contains("pick it up"))
    }

    private func report(_ results: [LocalItemResult], setAside: [String]) -> LocalCommandResult {
        LocalCommandResult(report: LocalReport(schema: 1, command: "sync_choose", presence: .fullRunner,
                                               results: results, setAside: setAside), exitCode: 0)
    }

    @Test func a_kept_message_with_a_dot_in_a_path_shows_no_fragment() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(nil)
        f.chooseCopyResult = .success(report([
            LocalItemResult(id: "skill:shared:notes", result: .kept, message: "Kept ~/My. Notes/skills/notes. Done.", candidates: []),
            LocalItemResult(id: "skill:claude-code:notes", result: .setAside, message: "Set aside.", candidates: [])],
            setAside: ["~/b/notes"]))
        let m = try await model(folder, f)
        m.requestChooseCopy(pair)
        await m.keepCopy("skill:shared:notes")
        let note = try #require(m.actionMessage)
        #expect(note == "Kept the Shared copy of notes. The other copy is in your backups (~/b/notes). Restore original setup puts it back.")
    }

    @Test func three_copies_say_so_in_the_body_and_list_every_backup() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(nil)
        f.chooseCopyResult = .success(report([
            LocalItemResult(id: "skill:shared:notes", result: .kept, message: "", candidates: []),
            LocalItemResult(id: "skill:claude-code:notes", result: .setAside, message: "", candidates: []),
            LocalItemResult(id: "skill:cursor:notes", result: .setAside, message: "", candidates: [])],
            setAside: ["~/b/1", "~/b/2"]))
        let m = try await model(folder, f, extraCopy: true)
        m.requestChooseCopy(pair + ["skill:cursor:notes"])
        #expect(presented(m)?.copies.count == 3 && presented(m)?.hasSeveralOthers == true)
        await m.keepCopy("skill:shared:notes")
        #expect(m.actionMessage == "Kept the Shared copy of notes. The other copies are in your backups (~/b/1, ~/b/2). Restore original setup puts them back.")
        #expect(Copy.text(.chooseCopyBodyMany) == "The copies differ. Scenery keeps the one you choose and backs up the others. Nothing is merged.")
    }

    @Test func three_copies_with_no_backup_path_say_so_without_empty_brackets() async throws {
        for aside: [String]? in [[], nil] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let f = try fake(nil)
            f.chooseCopyResult = .success(LocalCommandResult(report: LocalReport(
                schema: 1, command: "sync_choose", presence: .fullRunner, results: [
                    LocalItemResult(id: "skill:shared:notes", result: .kept, message: "", candidates: []),
                    LocalItemResult(id: "skill:claude-code:notes", result: .setAside, message: "", candidates: []),
                    LocalItemResult(id: "skill:cursor:notes", result: .setAside, message: "", candidates: [])],
                setAside: aside), exitCode: 0))
            let m = try await model(folder, f, extraCopy: true)
            m.requestChooseCopy(pair + ["skill:cursor:notes"])
            await m.keepCopy("skill:shared:notes")
            #expect(m.actionMessage == "Kept the Shared copy of notes. The other copies are in your backups. Restore original setup puts them back.")
        }
    }

    @Test func more_than_three_backups_are_counted_not_listed() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(nil)
        let m = try await model(folder, f, extraCopy: true)
        m.requestChooseCopy(pair + ["skill:cursor:notes"])
        f.chooseCopyResult = .success(report([
            LocalItemResult(id: "skill:shared:notes", result: .kept, message: "", candidates: [])],
            setAside: ["~/b/1", "~/b/2", "~/b/3", "~/b/4"]))
        await m.keepCopy("skill:shared:notes")
        #expect(m.actionMessage == "Kept the Shared copy of notes. The other copies are in your backups (4 folders). Restore original setup puts them back.")
    }

    @Test func a_thrown_runner_error_closes_the_sheet_and_shows_the_error() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(nil)
        f.chooseCopyResult = .failure(.helperMissing)
        let m = try await model(folder, f)
        m.requestChooseCopy(pair)
        await m.keepCopy("skill:shared:notes")
        #expect(presented(m) == nil && !m.isBusy && m.error != nil && m.actionMessage == nil)
    }

    @Test func keeping_an_id_that_is_not_in_the_sheet_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let m = try await model(folder, f)
        m.requestChooseCopy(pair)
        let calls = f.calls
        await m.keepCopy("skill:shared:mine")
        #expect(f.calls == calls && presented(m) != nil)
    }

    @Test func a_failure_for_one_copy_is_not_hidden_by_the_kept_notice() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(nil)
        f.chooseCopyResult = .success(report([
            LocalItemResult(id: "skill:shared:notes", result: .kept, message: "Kept.", candidates: []),
            LocalItemResult(id: "skill:claude-code:notes", result: .failed, message: "Could not move ~/.claude/skills/notes.", candidates: [])],
            setAside: []))
        let m = try await model(folder, f)
        m.requestChooseCopy(pair)
        await m.keepCopy("skill:shared:notes")
        #expect(m.actionMessage == nil)
        #expect(m.lastSummary?.failures.map(\.text) == ["Could not move ~/.claude/skills/notes."])
    }

    // MARK: The date shown is the newest file inside the copy

    private func tree() throws -> URL {
        let d = FileManager.default.temporaryDirectory.appendingPathComponent("scn-copy-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: d.appendingPathComponent("sub"), withIntermediateDirectories: true)
        return d
    }

    private func write(_ url: URL, _ date: Date) throws {
        try Data("x".utf8).write(to: url)
        try FileManager.default.setAttributes([.modificationDate: date], ofItemAtPath: url.path)
    }

    @Test func the_date_is_the_newest_file_not_the_folder() throws {
        let d = try tree(); defer { try? FileManager.default.removeItem(at: d) }
        let old = Date(timeIntervalSince1970: 1_000_000_000), mid = Date(timeIntervalSince1970: 1_500_000_000)
        let new = Date(timeIntervalSince1970: 1_700_000_000)
        try write(d.appendingPathComponent("SKILL.md"), old)
        try write(d.appendingPathComponent("sub/ref.md"), mid)
        try FileManager.default.setAttributes([.modificationDate: new.addingTimeInterval(500)], ofItemAtPath: d.path)
        #expect(ChooseCopyPresentation.diskModified(d) == mid)
        // Editing SKILL.md moves the date.
        try write(d.appendingPathComponent("SKILL.md"), new)
        #expect(ChooseCopyPresentation.diskModified(d) == new)
    }

    @Test func hidden_files_and_folders_do_not_move_the_date() throws {
        let d = try tree(); defer { try? FileManager.default.removeItem(at: d) }
        let old = Date(timeIntervalSince1970: 1_000_000_000), new = Date(timeIntervalSince1970: 1_700_000_000)
        try write(d.appendingPathComponent("SKILL.md"), old)
        try write(d.appendingPathComponent(".DS_Store"), new)
        try write(d.appendingPathComponent(".scenery-managed.json"), new)
        try FileManager.default.createDirectory(at: d.appendingPathComponent(".git"), withIntermediateDirectories: true)
        try write(d.appendingPathComponent(".git/HEAD"), new)
        try write(d.appendingPathComponent("sub/.DS_Store"), new)
        #expect(ChooseCopyPresentation.diskModified(d) == old)
        try write(d.appendingPathComponent("SKILL.md"), new)
        #expect(ChooseCopyPresentation.diskModified(d) == new)
    }

    @Test func a_linked_folder_reports_its_targets_files_and_nested_links_are_not_followed() throws {
        let target = try tree(), other = try tree()
        defer { try? FileManager.default.removeItem(at: target); try? FileManager.default.removeItem(at: other) }
        let own = Date(timeIntervalSince1970: 1_500_000_000), outside = Date(timeIntervalSince1970: 1_800_000_000)
        try write(target.appendingPathComponent("SKILL.md"), own)
        try write(other.appendingPathComponent("big.md"), outside)
        try FileManager.default.createSymbolicLink(at: target.appendingPathComponent("elsewhere"), withDestinationURL: other)
        try FileManager.default.createSymbolicLink(at: target.appendingPathComponent("alias.md"),
                                                   withDestinationURL: other.appendingPathComponent("big.md"))
        let link = FileManager.default.temporaryDirectory.appendingPathComponent("scn-link-\(UUID().uuidString)")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: target)
        defer { try? FileManager.default.removeItem(at: link) }
        #expect(ChooseCopyPresentation.diskModified(link) == own)
    }

    @Test func an_empty_or_missing_folder_has_no_date_and_the_walk_is_bounded() throws {
        let d = try tree(); defer { try? FileManager.default.removeItem(at: d) }
        #expect(ChooseCopyPresentation.diskModified(d) == nil)
        #expect(ChooseCopyPresentation.diskModified(d.appendingPathComponent("nope")) == nil)
        for i in 0..<30 { try write(d.appendingPathComponent("f\(i)"), Date(timeIntervalSince1970: 1_000_000_000 + Double(i))) }
        #expect(ChooseCopyPresentation.diskModified(d, limit: 5) != nil)
    }

    @Test func refused_choose_shows_the_runner_message_and_changes_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake("sync-choose-refused.json")
        let m = try await model(folder, f)
        let items = m.saved?.snapshot.inventory.items
        m.requestChooseCopy(pair)
        await m.keepCopy("skill:shared:notes")
        let s = try #require(m.lastSummary)
        #expect(s.notices.map(\.text) == ["There is no other copy to choose between; nothing was changed."])
        #expect(!s.fullRunnerRefused && m.actionMessage == nil && presented(m) == nil)
        #expect(m.saved?.snapshot.inventory.items == items)
    }

    @Test func sheet_cannot_open_while_busy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(folder, try fake())
        m.isBusy = true
        m.requestChooseCopy(pair)
        #expect(presented(m) == nil)
    }

    @Test func cancel_closes_the_sheet_and_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let m = try await model(folder, f)
        m.requestChooseCopy(pair)
        let calls = f.calls
        m.cancelChooseCopy()
        #expect(presented(m) == nil && f.calls == calls)
    }

    @Test func fewer_than_two_copies_rescans_instead_of_opening() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let m = try await model(folder, f)
        let before = f.calls.filter { $0 == .inventory }.count
        m.requestChooseCopy(["skill:shared:notes", "skill:shared:gone"])
        for _ in 0..<50 where f.calls.filter({ $0 == .inventory }).count == before { await Task.yield() }
        #expect(presented(m) == nil)
        #expect(f.calls.filter { $0 == .inventory }.count == before + 1)
    }

    @Test func show_in_finder_reveals_that_copys_folder_and_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let revealed = Revealed()
        let m = try await model(folder, f, revealed: revealed)
        m.requestChooseCopy(pair)
        let calls = f.calls
        m.showCopyInFinder("skill:claude-code:notes")
        m.showCopyInFinder("skill:shared:unknown")
        #expect(revealed.urls.map(\.path) == ["/Users/ada/.claude/skills/notes"])
        #expect(f.calls == calls && presented(m) != nil)
    }

    @Test func the_new_title_is_the_briefs_exact_text() {
        #expect(Copy.format(.chooseCopyTitle, "notes") == "Choose the copy of notes to keep")
        #expect(Copy.text(.chooseCopyBody) == "The two copies differ. Scenery keeps the one you choose and backs up the other. Nothing is merged.")
        #expect(Copy.format(.chooseCopyKeep, "Claude Code") == "Keep Claude Code copy")
    }
}

/// The chooser's selection: changed with the keyboard alone, never chosen for the user.
struct CopyChoiceTests {
    private func teams(synced: Bool, second: Bool = false) -> ChooseCopyPresentation {
        ChooseCopyPresentation(name: "notes", copies: [
            .init(id: "skill:claude-code:notes", client: "Claude Code", path: "~/.claude/skills/notes", modified: nil),
            .init(id: "skill:shared:notes", client: "Shared", path: "~/.agents/skills/notes", modified: nil, synced: synced),
        ])
    }

    @Test func arrowKeysChangeTheChoiceAndTheButtonFollows() {
        var c = ConflictGroup(candidates: ["skill:claude-code:notes", "skill:shared:notes"])
            .choice(inventory: try? Fixtures.inventory("inventory-stray.json"))
        #expect(c.selected == "skill:shared:notes", "the managed copy is the one in use")
        #expect(c.keepTitle == "Keep Shared copy")
        c.move(by: -1)
        #expect(c.selected == "skill:claude-code:notes" && c.keepTitle == "Keep Claude Code copy")
        c.move(by: -1)
        #expect(c.selected == "skill:claude-code:notes", "it stops at the first copy")
        c.move(by: 1)
        #expect(c.selected == "skill:shared:notes")
    }

    @Test func freeModeWithNoManagedCopySelectsNothing() throws {
        var c = ConflictGroup(candidates: ["skill:claude-code:notes", "skill:shared:notes"])
            .choice(inventory: try Fixtures.inventory("inventory-unmanaged.json"))
        #expect(c.selected == nil && c.chosen == nil)
        #expect(c.keepTitle == "Keep selected copy" && !c.canKeep, "disabled, so Return does nothing")
        c.move(by: 1)
        #expect(c.selected == "skill:claude-code:notes" && c.canKeep && c.keepTitle == "Keep Claude Code copy")
    }

    @Test func teamsSelectsOnlyTheSyncedCopy() {
        let synced = teams(synced: true).choice
        #expect(synced.selected == "skill:shared:notes" && synced.canKeep)
        var none = teams(synced: false).choice
        #expect(none.selected == nil && !none.canKeep && none.keepTitle == "Keep selected copy")
        none.select("skill:shared:notes")
        #expect(none.selected == "skill:shared:notes")
        none.move(by: -1)
        #expect(none.selected == "skill:claude-code:notes")
    }

    @Test func aStrayThatCannotBeKeptIsNeverSelected() {
        var c = teams(synced: true).choice
        c.select("skill:claude-code:notes")
        #expect(c.selected == "skill:shared:notes")
        c.move(by: -1)
        #expect(c.selected == "skill:shared:notes", "arrow keys skip a copy that cannot be kept")
    }

    @Test func backwardFromNothingPicksTheLastAndPositionsRead() {
        var c = CopyChoice(options: ["a", "b", "c"].map { .init(id: $0, title: $0.uppercased(), canKeep: true, isCurrent: false) })
        c.move(by: -1)
        #expect(c.selected == "c")
        #expect(c.position(of: "a") == "1 of 3" && c.position(of: "c") == "3 of 3")
        #expect(Copy.text(.copyChoiceSelected) == "Selected" && Copy.text(.useCopyButton) == "Use this copy\u{2026}")
    }
}
