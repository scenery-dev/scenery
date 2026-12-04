import Foundation
import Testing
@testable import SceneryKit

struct ResultsSectionsTests {
    @Test func copies_in_every_client_are_one_row_with_every_id() {
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T14:02:00Z", items: [
            makeItem(client: "vscode", name: "a"), makeItem(client: "cursor", name: "a"),
            makeItem(client: "claude-code", name: "a"), makeItem(client: "shared", name: "a"),
        ])
        let rows = ResultsSections.rows(inv, managementAllowed: true)
        #expect(rows.count == 1)
        #expect(rows[0].ids == ["skill:claude-code:a", "skill:cursor:a", "skill:shared:a", "skill:vscode:a"])
        #expect(rows[0].id == "skill:claude-code:a")
    }

    @Test func rows_sort_by_kind_then_name() {
        let inv = Inventory(schema: 1, runnerVersion: "2", scannedAt: "2026-12-02T14:02:00Z", items: [
            makeItem(kind: .mcp, name: "a"), makeItem(kind: .plugin, name: "z"),
            makeItem(kind: .skill, name: "b"), makeItem(kind: .skill, name: "A"), makeItem(kind: .plugin, name: "y"),
        ])
        let names = ResultsSections.rows(inv, managementAllowed: true).map { "\($0.kindLabel):\($0.name)" }
        #expect(names == ["skill:A", "skill:b", "plugin:y", "plugin:z", "MCP server:a"])
    }

    @Test func counts_from_unmanaged_fixture() throws {
        let counts = ResultsSections.counts(try Fixtures.inventory("inventory-unmanaged.json"))
        #expect(counts == Counts(skills: 3, plugins: 3, mcpServers: 1, clients: 2))
    }

    @Test func unknown_client_uses_raw_id() {
        #expect(ResultsSections.clientTitle("zed") == "zed")
        #expect(ResultsSections.clientTitle("claude-code") == "Claude Code")
        #expect(ResultsSections.clientTitle("shared") == "Shared")
    }

    @Test func fixture_rows_merge_the_two_notes_copies() throws {
        let rows = ResultsSections.rows(try Fixtures.inventory("inventory-unmanaged.json"), managementAllowed: true)
        #expect(rows.count == 7)
        let notes = try #require(rows.first { $0.name == "notes" })
        #expect(notes.ids == ["skill:claude-code:notes", "skill:shared:notes"])
        let skillNames = rows.filter { $0.kindLabel == "skill" }.map(\.name)
        #expect(skillNames == skillNames.sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending })
        #expect(rows.prefix(3).allSatisfy { $0.kindLabel == "skill" })
    }

    @Test func counts_line_wording() {
        #expect(ResultsModel.countsLine(Counts(skills: 12, plugins: 3, mcpServers: 5, clients: 2))
            == "12 skills · 3 plugins · 5 MCP servers")
        #expect(ResultsModel.countsLine(Counts(skills: 1, plugins: 1, mcpServers: 1, clients: 1))
            == "1 skill · 1 plugin · 1 MCP server")
        #expect(ResultsModel.countsLine(Counts(skills: 0, plugins: 0, mcpServers: 0, clients: 0))
            == "0 skills · 0 plugins · 0 MCP servers")
    }

    @Test func scanned_text_is_relative_with_absolute_help() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        let date = try #require(inv.scannedDate)
        let now = date.addingTimeInterval(3 * 3600)
        let text = ResultsModel.scannedText(inv, now: now)
        #expect(text.hasPrefix("scanned "))
        #expect(text.contains("3 hours ago"))
        #expect(!ResultsModel.scannedAbsolute(inv).isEmpty)
    }
}

@MainActor
struct AppModelTests {
    private func model(_ fake: FakeRunnerClient, _ folder: AppFolder) -> AppModel {
        AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder))
    }

    @Test func start_without_saved_scan_is_welcome() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = model(try FakeRunnerClient(), folder)
        await m.start()
        #expect(m.route == .welcome)
        #expect(m.saved == nil)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
    }

    @Test func start_with_saved_scan_is_results() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        _ = try ScanStore(folder: folder).save(
            InventorySnapshot(inventory: try Fixtures.inventory("inventory-managed.json"),
                              raw: try Fixtures.data("inventory-managed.json")))
        let m = model(fake, folder)
        await m.start()
        #expect(m.route == .results)
        #expect(m.saved?.snapshot.inventory == (try Fixtures.inventory("inventory-managed.json")))
        #expect(fake.calls.isEmpty)
    }

    @Test func scan_saves_and_routes_to_results() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        #expect(fake.calls == [.inventory])
        #expect(m.route == .results)
        #expect(m.error == nil)
        #expect(!m.isBusy)
        #expect(!m.saveFailed)
        #expect(try Data(contentsOf: try #require(m.saved).fileURL) == (try Fixtures.data("inventory-unmanaged.json")))
        #expect(ScanStore(folder: folder).load() == m.saved)
    }

    @Test func scan_failure_keeps_previous_saved_scan() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        let before = try #require(m.saved)
        fake.inventoryResult = .failure(.timedOut(command: "scenery inventory --json"))
        await m.scan()
        #expect(m.saved == before)
        #expect(m.error == .timedOut(command: "scenery inventory --json"))
        #expect(!m.isBusy)
        #expect(m.route == .results)
        #expect(ScanStore(folder: folder).load() == before)
    }

    @Test func failed_first_scan_stays_on_welcome_and_retry_clears_the_error() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        fake.inventoryResult = .failure(.rootRefused)
        let m = model(fake, folder)
        await m.start()
        await m.scan()
        #expect(m.route == .welcome)
        #expect(m.error == .rootRefused)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
        fake.inventoryResult = .success(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-unmanaged.json"), raw: try Fixtures.data("inventory-unmanaged.json")))
        await m.scan()
        #expect(m.error == nil)
        #expect(m.route == .results)
    }

    @Test func missing_helper_is_an_error_state() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let m = AppModel(runner: MissingHelperRunner(), scans: ScanStore(folder: folder),
                         appState: AppStateStore(folder: folder))
        await m.start()
        await m.scan()
        #expect(m.error == .helperMissing)
        #expect(m.route == .welcome)
        #expect(!m.isBusy)
    }

    @Test func live_runner_without_helper_is_missing_helper_runner() async throws {
        let runner = LiveRunner.make(
            bundleURL: URL(fileURLWithPath: "/nonexistent/Scenery.app"), environment: [:],
            registry: URL(string: "https://app.scenery.dev")!)
        do {
            _ = try await runner.inventory()
            Issue.record("expected helperMissing")
        } catch let e as RunnerError {
            #expect(e == .helperMissing)
        }
    }

    @Test func unwritable_folder_still_shows_results_and_says_so() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try FileManager.default.createDirectory(
            at: folder.url.deletingLastPathComponent(), withIntermediateDirectories: true)
        // a file where the folder should be makes the save fail
        try Data().write(to: folder.url)
        let m = model(try FakeRunnerClient(), folder)
        await m.start()
        await m.scan()
        #expect(m.route == .results)
        #expect(m.saved != nil)
        #expect(m.saveFailed)
        #expect(m.error == nil)
    }

    @Test func scan_while_busy_is_ignored() async throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let m = model(fake, folder)
        await m.start()
        async let first: Void = m.scan()
        await m.scan()
        await first
        #expect(fake.calls == [.inventory])
    }
}

struct ErrorCopyTests {
    @Test func retry_only_where_it_can_help() {
        #expect(!RunnerError.helperMissing.isRetryable)
        #expect(!RunnerError.incompatibleSchema(2).isRetryable)
        #expect(!RunnerError.usage(stderr: "x").isRetryable)
        #expect(RunnerError.timedOut(command: "x").isRetryable)
        #expect(RunnerError.rootRefused.isRetryable)
        #expect(RunnerError.unreadableOutput(exitCode: 1, stderr: "").isRetryable)
        #expect(RunnerError.launchFailed("x").isRetryable)
    }

    @Test func empty_inventory_text() {
        #expect(Copy.text(.emptyInventory).hasPrefix("Nothing was found."))
    }

    @Test func every_error_has_plain_text() throws {
        let errors: [RunnerError] = [
            .helperMissing, .incompatibleSchema(2), .incompatibleSchema(nil),
            .unreadableOutput(exitCode: 1, stderr: "x"), .usage(stderr: "x"), .rootRefused,
            .timedOut(command: "scenery inventory --json"), .launchFailed("x"),
        ]
        let banned = try NSRegularExpression(pattern: #"(?i)\b(safe|safely|clean|secure|guarantee[sd]?)\b"#)
        for e in errors {
            let text = Copy.message(for: e)
            #expect(!text.isEmpty)
            #expect(banned.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) == nil, "\(e)")
        }
        #expect(Copy.message(for: .helperMissing) != Copy.message(for: .rootRefused))
    }
}
