import Foundation
import Testing
@testable import SceneryKit

@MainActor
struct ChooseCopyTests {
    final class Revealed: @unchecked Sendable { var urls: [URL] = [] }

    private let pair = ["skill:claude-code:notes", "skill:shared:notes"]

    private func model(_ folder: AppFolder, _ f: FakeRunnerClient, revealed: Revealed = Revealed(),
                       dates: [String: Date] = [:]) async throws -> AppModel {
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let h = FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         copyModified: { dates[$0.path] }, revealCopy: { revealed.urls.append($0) })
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
        // The runner's own word that it is not running is kept, and its first sentence is not repeated.
        #expect(note.contains("The Scenery runner is not running."))
        #expect(!note.contains("Kept ~/.agents"))
        #expect(m.lastSummary == nil)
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
        #expect(Copy.text(.chooseCopyBody) == "The other copy is moved to your backups. Restore original setup puts it back.")
        #expect(Copy.text(.chooseCopyKeep) == "Keep this one")
    }
}
