import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"
private let fetcherItem = "market:\(repo):skill:skills/fetcher"
private let proofreadItem = "market:\(repo):skill:plugins/writing/skills/proofread"
private let pluginItem = "market:\(repo):plugin:writing"

/// The owner's rule (2026-12-16): a button whose action can be undone acts at once and then reads Undo; one that
/// cannot asks first, says what is lost and the only way back, and runs nothing until confirmed.
@MainActor
struct UndoRuleTests {
    private func isManage(_ c: FakeRunnerClient.Call) -> Bool { if case .manage = c { return true } else { return false } }

    private func freeModel(_ f: FakeRunnerClient, _ folder: AppFolder) async -> AppModel {
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return m
    }

    private func marketModel(_ market: FakeMarketClient, _ folder: AppFolder,
                             cache: String = "market-add.json") async throws -> (AppModel, ScriptedRunner) {
        let inv = try Fixtures.inventory("inventory-market.json")
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inv, raw: try Fixtures.data("inventory-market.json")))
        try MarketStore(folder: folder).save(try Fixtures.market(cache).report)
        let runner = ScriptedRunner([inv])
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator(), market: market, marketStore: MarketStore(folder: folder))
        await m.start()
        m.showRepository(repo)
        return (m, runner)
    }

    private func current(_ m: AppModel) -> Presentation? { m.presentations.current?.presentation }

    /// `market-add.json` with fetcher installed and proofread waiting for an update (a skill installed alone).
    private func cacheWithSkillUpdate(_ folder: AppFolder) throws {
        var object = try #require(try JSONSerialization.jsonObject(with: Fixtures.data("market-add.json")) as? [String: Any])
        var sources = try #require(object["sources"] as? [[String: Any]])
        var items = try #require(sources[0]["items"] as? [[String: Any]])
        for i in items.indices where items[i]["id"] as? String == proofreadItem { items[i]["state"] = "update_available" }
        sources[0]["items"] = items
        object["sources"] = sources
        let report = try RunnerJSON.decoder().decode(MarketReport.self, from: JSONSerialization.data(withJSONObject: object))
        try MarketStore(folder: folder).save(report)
    }

    // MARK: Add to Scenery

    @Test func add_to_scenery_asks_first_and_cancel_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-unmanaged.json", local: "local-manage-keep.json")
        let m = await freeModel(f, folder)
        let id = "skill:claude-code:pdf-tools"
        await m.request(.manage, on: [id])
        #expect(current(m) == .manageConfirm([id]))
        #expect(!f.calls.contains(where: isManage), "nothing runs before the answer")
        let c = try #require(m.confirmation(for: .manageConfirm([id])))
        #expect(c.title == "Add pdf-tools to Scenery?")
        #expect(c.message.contains("only Restore original setup in Settings puts it back"))
        #expect(c.confirmLabel == "Add to Scenery" && c.isIrreversible && c.defaultChoice == nil)
        await m.answer(.cancel, to: .manageConfirm([id]))
        viewReportsDismissed(m.presentations)
        #expect(current(m) == nil && !f.calls.contains(where: isManage))
        // The Action needed row's Add to Scenery asks the same way; yes runs `local manage` with that id.
        let row = try #require(m.actionNeededRows.first { $0.ids.contains(id) && $0.button == .addToScenery })
        #expect(ActionNeededButton.addToScenery.title == "Add to Scenery\u{2026}")
        await m.performActionNeeded(row)
        #expect(current(m) == .manageConfirm(row.ids))
        #expect(!f.calls.contains(where: isManage))
        await m.answer(.confirm, to: .manageConfirm(row.ids))
        #expect(f.calls.contains { if case .manage(_, .ids(let ids), []) = $0 { return ids == [id] }; return false })
    }

    @Test func choose_a_copy_runs_at_once_since_its_sheet_is_the_question() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-unmanaged.json", local: "local-manage-conflict.json")
        let m = await freeModel(f, folder)
        let row = try #require(m.actionNeededRows.first { $0.name == "notes" })
        #expect(row.button == .chooseCopy)
        await m.request(.manage, on: row.ids)
        #expect(f.calls.contains(where: isManage), "no confirmation in front of the choose sheet")
        if case .manageConfirm = current(m) { Issue.record("asked first") }
    }

    // MARK: Turn on

    /// "Remove takes it out of them again" must be true for THIS row: a row that offers Remove keeps the default
    /// button; a tool the app cannot remove (a plugin Claude Code installed) or a full runner is irreversible.
    @Test func turn_on_is_reversible_only_where_this_row_can_be_removed() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-disabled.json", local: "local-enable.json")
        let m = await freeModel(f, folder)
        let rows = m.itemRowsByID
        let removable = "skill:shared:pdf-tools"
        #expect(rows[removable]?.actions.contains(.turnOn) == true && rows[removable]?.actions.contains(.remove) == true)
        let yes = try #require(m.confirmation(for: .turnOnConfirm([removable])))
        #expect(!yes.isIrreversible && yes.defaultChoice == .confirm && yes.message.contains("Remove takes it out of them again"))
        // An id with no Turn on row at all is not "reversible" either.
        let none = try #require(m.confirmation(for: .turnOnConfirm(["skill:shared:nothing"])))
        #expect(none.isIrreversible)
        m.lastPresence = .fullRunner
        let full = try #require(m.confirmation(for: .turnOnConfirm([removable])))
        #expect(full.isIrreversible && full.message.contains("cannot remove it here"))
    }

    @Test func turn_on_asks_first_and_cancel_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-disabled.json", local: "local-enable.json")
        let m = await freeModel(f, folder)
        let id = "skill:shared:pdf-tools"
        await m.request(.turnOn, on: [id])
        #expect(current(m) == .turnOnConfirm([id]))
        #expect(!f.calls.contains(.enable([id])))
        let c = try #require(m.confirmation(for: .turnOnConfirm([id])))
        #expect(c.title == "Turn on pdf-tools?")
        #expect(c.message == "pdf-tools goes back into your AI clients on this Mac. The app has no Turn off: Remove takes it out of them again.")
        #expect(c.confirmLabel == "Turn on" && !c.isIrreversible && c.defaultChoice == .confirm)
        await m.answer(.cancel, to: .turnOnConfirm([id]))
        #expect(!f.calls.contains(.enable([id])))
        viewReportsDismissed(m.presentations)
        await m.request(.turnOn, on: [id])
        await m.answer(.confirm, to: .turnOnConfirm([id]))
        #expect(f.calls.contains(.enable([id])))
    }

    // MARK: Marketplace Uninstall

    @Test func uninstall_asks_first_and_cancel_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let (m, _) = try await marketModel(market, folder, cache: "market-install-name-taken.json")
        m.requestUninstall([fetcherItem])
        #expect(current(m) == .marketUninstallConfirm([fetcherItem]))
        #expect(market.calls.isEmpty)
        let c = try #require(m.confirmation(for: .marketUninstallConfirm([fetcherItem])))
        #expect(c.title == "Uninstall fetcher?")
        #expect(c.message.contains("Only Install in the Marketplace brings it back"))
        #expect(c.confirmLabel == "Uninstall" && c.isIrreversible && c.defaultChoice == nil)
        await m.answer(.cancel, to: .marketUninstallConfirm([fetcherItem]))
        #expect(market.calls.isEmpty)
        viewReportsDismissed(m.presentations)
        m.requestUninstall([fetcherItem])
        await m.answer(.confirm, to: .marketUninstallConfirm([fetcherItem]))
        #expect(market.calls == [.uninstall([fetcherItem])])
    }

    // MARK: Marketplace Update

    @Test func update_of_a_skill_asks_first_and_names_the_repository() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let (m, _) = try await marketModel(market, folder, cache: "market-list-plugin-update.json")
        let item = "market:\(repo):skill:plugins/writing/skills/proofread"
        await m.update([item])
        let ask = MarketUpdateRequest(install: [], update: [item], fromSelection: false)
        #expect(current(m) == .marketUpdateConfirm(ask))
        #expect(market.calls.isEmpty)
        let c = try #require(m.confirmation(for: .marketUpdateConfirm(ask)))
        #expect(c.title == "Update proofread?")
        #expect(c.message.contains("with the version from \(repo)") && c.message.contains("cannot go back"))
        #expect(c.confirmLabel == "Update" && c.isIrreversible && c.defaultChoice == nil)
        await m.answer(.cancel, to: .marketUpdateConfirm(ask))
        #expect(market.calls.isEmpty)
        viewReportsDismissed(m.presentations)
        await m.update([item])
        await m.answer(.confirm, to: .marketUpdateConfirm(ask))
        #expect(market.calls == [.update([item], false)])
        #expect(m.installUndo.isEmpty, "an update has no Undo")
    }

    @Test func install_n_with_an_update_among_the_ticks_asks_first() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let (m, _) = try await marketModel(market, folder)
        try cacheWithSkillUpdate(folder)
        await m.start()
        m.showRepository(repo)
        let tidy = fetcherItem
        m.marketSelection = [tidy]
        func bulkTitle() -> String? { m.catalogMenuEntries(for: m.selectedCatalogRowIDs).last?.title }
        // The fetcher has a finding: like its own button, it asks first, so the count carries the ellipsis.
        #expect(bulkTitle() == "Install\u{2026}")
        m.marketSelection = [tidy, proofreadItem]
        #expect(bulkTitle() == "Install (2)\u{2026}")
        m.marketSelection = [tidy, proofreadItem]
        await m.performCatalogSelection(.install)
        let ask = MarketUpdateRequest(install: [tidy], update: [proofreadItem], fromSelection: true)
        #expect(current(m) == .marketUpdateConfirm(ask))
        #expect(m.confirmation(for: .marketUpdateConfirm(ask))?.title == "Install 1 and update 1 skills?")
        #expect(market.calls.isEmpty)
        await m.answer(.confirm, to: .marketUpdateConfirm(ask))
        #expect(market.calls == [.install([tidy], false), .update([proofreadItem], false)])
        #expect(m.marketSelection.isEmpty)
    }

    // MARK: Marketplace Install and its Undo

    @Test func install_runs_at_once_then_undo_uninstalls_exactly_it() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(uninstall: "market-add.json")
        let (m, _) = try await marketModel(market, folder)
        await m.install([proofreadItem])
        #expect(current(m) == nil, "no confirmation")
        #expect(market.calls == [.install([proofreadItem], false)])
        #expect(m.installUndo[proofreadItem] == InstallUndo(itemID: proofreadItem, name: "proofread"))
        #expect(m.installUndo.count == 1)
        #expect(Copy.format(.undoInstallNamed, "proofread") == "Undo installing proofread")
        await m.undoInstall(proofreadItem)
        #expect(market.calls.last == .uninstall([proofreadItem]), "no Uninstall confirmation in the way")
        #expect(current(m) == nil)
        #expect(m.installUndo.isEmpty, "back to Install: the catalog lists it available again")
    }

    @Test func a_failed_undo_shows_the_runners_words_and_keeps_undo() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // The answer to the uninstall: refused, the item still installed.
        let market = try FakeMarketClient(uninstall: "market-install-name-taken.json")
        let (m, _) = try await marketModel(market, folder)
        await m.install([proofreadItem])
        await m.undoInstall(proofreadItem)
        let words = try Fixtures.market("market-install-name-taken.json").report.results[0].message
        #expect(m.actionMessage == words)
        #expect(m.installUndo[proofreadItem] != nil)
    }

    @Test func no_undo_for_an_install_that_did_not_install() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-findings.json"])
        let (m, _) = try await marketModel(market, folder)
        await m.install([fetcherItem])
        #expect(m.installUndo.isEmpty, "Install anyway still asks; nothing was installed")
    }

    @Test func install_anyway_gets_undo_too() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-findings.json", "market-install-accepted.json"])
        let (m, _) = try await marketModel(market, folder)
        await m.install([fetcherItem])
        guard case .installFindings = current(m) else { Issue.record("Install anyway sheet"); return }
        await m.confirmInstallAnyway()
        let installed = try Fixtures.market("market-install-accepted.json").report.results.filter { $0.result == .installed }.map(\.id)
        #expect(Set(m.installUndo.keys) == Set(installed.filter { $0 == fetcherItem }))
    }

    @Test func a_plugin_installed_from_its_card_gets_undo() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(list: "market-install-plugin.json", install: ["market-install-plugin.json"])
        let (m, _) = try await marketModel(market, folder)
        await m.installPlugin(pluginItem)
        #expect(m.installUndo[pluginItem] != nil)
        await m.undoInstall(pluginItem)
        #expect(market.calls.contains(.uninstall([pluginItem])))
    }

    @Test func install_undo_goes_when_the_person_leaves_the_page_or_restores() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let (m, _) = try await marketModel(market, folder)
        await m.install([proofreadItem])
        // The detail page and back keep it.
        m.showCatalogDetail(proofreadItem)
        #expect(m.installUndo[proofreadItem] != nil)
        m.closeDetail()
        #expect(m.installUndo[proofreadItem] != nil)
        m.selectSidebar(.category(.all))
        #expect(m.installUndo.isEmpty)
        // A whole-Mac restore drops it too.
        let folder2 = tempFolder(); defer { cleanUp(folder2) }
        let (m2, _) = try await marketModel(try FakeMarketClient(), folder2)
        await m2.install([proofreadItem])
        #expect(!m2.installUndo.isEmpty)
        await m2.restore()
        #expect(m2.installUndo.isEmpty)
    }

    // MARK: Archive Add back and its Undo

    private func archiveModel(_ folder: AppFolder) async throws -> (AppModel, FakeRunnerClient) {
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        f.restoreOneResult = .success(LocalCommandResult(report: try Fixtures.report("local-restore-one.json"),
                                                         exitCode: try Fixtures.entry("local-restore-one.json").exit))
        let m = await freeModel(f, folder)
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        f.archiveResult = .success(try Fixtures.archive("local-archive-empty.json"))
        await m.addBack("skill:shared:notes")
        return (m, f)
    }

    @Test func undo_on_added_back_removes_it_again_with_no_dialog() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await archiveModel(folder)
        let row = try #require(m.addedBackRows.first)
        #expect(current(m) == nil)
        // The runner drops it from the scan and lists it in the Archive again.
        let full = try Fixtures.inventory("inventory-managed.json")
        f.inventoryResult = .success(InventorySnapshot(
            inventory: Inventory(schema: full.schema, runnerVersion: full.runnerVersion, scannedAt: full.scannedAt,
                                 items: full.items.filter { $0.id != "skill:shared:notes" }), raw: Data("{}".utf8)))
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        let before = f.calls.count
        await m.undoAddBack(row.id)
        #expect(current(m) == nil)
        #expect(Array(f.calls.dropFirst(before)) == [.remove(["skill:shared:notes"]), .inventory, .archive])
        #expect(m.addedBackRows.isEmpty)
        #expect(m.archiveListRows.map(\.id) == ["skill:shared:notes"], "a plain Archive row again")
        #expect(m.removeNotice == nil)
    }

    @Test func return_twice_on_one_archive_row_runs_add_back_then_undo_with_the_selection_kept() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-remove.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        f.restoreOneResult = .success(LocalCommandResult(report: try Fixtures.report("local-restore-one.json"),
                                                         exitCode: try Fixtures.entry("local-restore-one.json").exit))
        let m = await freeModel(f, folder)
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        m.archiveSelection = ["skill:shared:notes"]
        // Return 1: Add back. The row is "Added back" and stays selected.
        f.archiveResult = .success(try Fixtures.archive("local-archive-empty.json"))
        await m.performArchiveReturn(ids: m.selectedArchiveRowIDs)
        let row = try #require(m.addedBackRows.first)
        #expect(m.archiveSelection == [row.id], "the selection followed the row to its Added back id")
        #expect(m.selectedArchiveRowIDs == [row.id])
        // Return 2: Undo, on that same row. The tool is in the Archive again and still selected.
        let full = try Fixtures.inventory("inventory-managed.json")
        f.inventoryResult = .success(InventorySnapshot(
            inventory: Inventory(schema: full.schema, runnerVersion: full.runnerVersion, scannedAt: full.scannedAt,
                                 items: full.items.filter { $0.id != "skill:shared:notes" }), raw: Data("{}".utf8)))
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        let before = f.calls.count
        await m.performArchiveReturn(ids: m.selectedArchiveRowIDs)
        #expect(f.calls.dropFirst(before).contains(.remove(["skill:shared:notes"])), "the second Return ran Undo")
        #expect(m.addedBackRows.isEmpty)
        #expect(m.archiveSelection == ["skill:shared:notes"], "still selected, as the plain Archive row")
        // Return 3: Add back again.
        f.archiveResult = .success(try Fixtures.archive("local-archive-empty.json"))
        f.inventoryResult = .success(InventorySnapshot(inventory: full, raw: Data("{}".utf8)))
        await m.performArchiveReturn(ids: m.selectedArchiveRowIDs)
        #expect(m.addedBackRows.count == 1 && m.selectedArchiveRowIDs.count == 1)
    }

    @Test func a_failed_undo_on_added_back_shows_the_runners_words_and_keeps_the_row() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, f) = try await archiveModel(folder)
        let row = try #require(m.addedBackRows.first)
        f.localResult = .success(LocalCommandResult(report: LocalReport(
            schema: 1, command: "remove", presence: .freeMode,
            results: [LocalItemResult(id: "skill:shared:notes", result: .failed, message: "Could not remove notes.",
                                      candidates: [])], setAside: nil), exitCode: 1))
        await m.undoAddBack(row.id)
        #expect(m.addedBackRows.map(\.id) == [row.id])
        let shown = (m.lastSummary.map { "\($0)" } ?? "") + (m.actionMessage ?? "")
        #expect(shown.contains("Could not remove notes."))
    }

    @Test func added_back_rows_go_when_the_person_leaves_the_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await archiveModel(folder)
        #expect(m.addedBackRows.count == 1)
        m.selectSidebar(.category(.archive))
        #expect(m.addedBackRows.isEmpty)
        #expect(Copy.format(.undoAddBackNamed, "notes") == "Undo adding notes back")
    }

    @Test func teams_add_back_asks_first_since_the_portal_keeps_it() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-remove-teams.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        f.restoreOneResult = .success(LocalCommandResult(report: try Fixtures.report("local-restore-one.json"),
                                                         exitCode: 0))
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        let id = "skill:shared:notes"
        await m.addBack(id)
        #expect(current(m) == .addBackConfirm([id]))
        #expect(!f.calls.contains(.restoreOne([id])))
        let c = try #require(m.confirmation(for: .addBackConfirm([id])))
        #expect(c.title == "Add notes back to this Mac?")
        #expect(c.message.contains("Scenery portal") && c.message.contains("cannot put it back in the Archive"))
        #expect(c.confirmLabel == "Add back" && c.isIrreversible && c.defaultChoice == nil)
        await m.answer(.cancel, to: .addBackConfirm([id]))
        #expect(!f.calls.contains(.restoreOne([id])))
        viewReportsDismissed(m.presentations)
        await m.addBack(id)
        await m.answer(.confirm, to: .addBackConfirm([id]))
        #expect(f.calls.contains(.restoreOne([id])))
        #expect(m.addedBackRows.isEmpty, "no Undo in Teams mode")
    }
}
