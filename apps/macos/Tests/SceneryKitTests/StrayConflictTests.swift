import Foundation
import Testing
@testable import SceneryKit

/// Free mode manages `notes`; a different, unmanaged copy sits at Claude Code's path. "Choose a copy…" asks which
/// one to keep in the same sheet as two unmanaged copies, and keeping one runs `manage --keep`.
@MainActor
struct StrayConflictTests {
    private let stray = "skill:claude-code:notes"
    private let managed = "skill:shared:notes"

    private func model(_ fake: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return m
    }

    private func fake() throws -> FakeRunnerClient {
        try FakeRunnerClient(inventory: "inventory-stray.json", local: "local-manage-conflict-managed.json")
    }

    private func notesRow(_ m: AppModel) -> ActionNeededRow? {
        m.actionNeededRows.first { $0.name == "notes" }
    }

    @Test func choose_a_copy_opens_the_sheet_with_both_copies_and_keep_runs_manage_keep() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        let m = await model(f, folder)
        let row = try #require(notesRow(m))
        #expect(row.button == .chooseCopy)
        #expect(row.why.word == "Copies differ")

        await m.performActionNeeded(row)
        let group = try #require(m.pendingConflict, "no sheet opened")
        #expect(group.candidates == [stray, managed])
        #expect(group.isChoosable)
        // The sheet asks; no notice behind it repeats the runner's sentence.
        #expect(m.lastSummary == nil)

        f.localResult = .success(LocalCommandResult(
            report: try Fixtures.report("local-manage-keep-managed.json"), exitCode: 0))
        f.inventoryResult = .success(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-stray-kept.json"),
            raw: try Fixtures.data("inventory-stray-kept.json")))
        await m.resolveConflict(group, keep: managed)
        let file = ScanStore(folder: folder).fileURL
        #expect(f.calls.contains(.manage(file, .ids([stray, managed]), [managed])))
        #expect(m.pendingConflict == nil)
        #expect(m.error == nil)
        // The notice says what happened in plain words, not "Done: 2 items."
        #expect(m.lastSummary == nil)
        #expect(m.actionMessage == "Kept the Shared copy of notes. The other copy is in the backups.")
        // The row leaves Action needed, and the warning mark on notes in All tools is gone.
        #expect(notesRow(m) == nil)
        let inventory = try #require(m.saved?.snapshot.inventory)
        let notes = ResultsSections.rows(inventory, category: .all, managementAllowed: true)
            .filter { $0.name == "notes" }
        #expect(!notes.isEmpty)
        #expect(notes.allSatisfy { $0.mark != .warning })
    }

    @Test func the_managed_copy_is_labelled_as_the_one_in_use() throws {
        let items = try Fixtures.inventory("inventory-stray.json").items
        let byID = Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        #expect(ConflictGroup.copyTitle(try #require(byID[managed])) == "Shared, in use now")
        #expect(ConflictGroup.copyTitle(try #require(byID[stray])) == "Claude Code")
        #expect(Copy.format(.conflictInUse, "Shared") == "Shared, in use now")
    }

    @Test func the_diff_compares_the_stray_with_the_managed_copy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake()
        f.compareLocalResult = .success(SyncCompareResult(
            report: try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("local-compare-managed.json")),
            exitCode: 0))
        let m = await model(f, folder)
        // Asked in either order, the runner is asked about the copy it has not taken over.
        let state = await m.compareCopies(ids: [managed, stray])
        #expect(f.calls.contains(.compareLocalCopy(stray)))
        #expect(!f.calls.contains(.compareLocalCopy(managed)))
        guard case .ready(let p) = state else { Issue.record("not ready: \(state)"); return }
        #expect(p.hereLabel == "Claude Code")
        #expect(p.others.first?.label == "Shared")
    }

    @Test func a_sheet_for_one_conflict_keeps_the_other_notices() throws {
        let fixture = try Fixtures.report("local-manage-conflict-managed.json")
        let s = ActionSummarizer.summarize(LocalCommandResult(report: fixture, exitCode: 3))
        #expect(s.conflicts.count == 1 && s.notices.isEmpty)
        #expect(ActionSummarizer.withoutChoosableConflicts(s) == nil)
        let mixed = ActionSummary(succeeded: ["a"], conflicts: s.conflicts, changed: [], fullRunnerRefused: false,
                                  notices: [], failures: [ItemNotice(id: "b", text: "x")])
        let rest = try #require(ActionSummarizer.withoutChoosableConflicts(mixed))
        #expect(rest.conflicts.isEmpty && rest.succeeded == ["a"] && rest.failures.count == 1)
    }

    @Test func keeping_among_three_copies_names_the_others_in_the_plural() {
        #expect(Copy.format(.conflictKeptMany, "Claude Code", "notes")
            == "Kept the Claude Code copy of notes. The other copies are in the backups.")
        #expect(Copy.text(.addRepository) == "Add repository\u{2026}")
    }
}
