import Foundation
import Testing
@testable import SceneryKit

private let repo = "scenery-fixtures/market-demo"
private let fetcherItem = "market:\(repo):skill:skills/fetcher"
private let proofreadItem = "market:\(repo):skill:plugins/writing/skills/proofread"
private let notesItem = "market:\(repo):skill:skills/notes"
private let pluginItem = "market:\(repo):plugin:writing"

@MainActor
struct MarketModelTests {
    /// A model with a saved scan (so the results screen shows) and the given market client.
    private func model(_ runner: RunnerClient, _ market: MarketClient?, _ folder: AppFolder,
                       cache: String? = nil, handover: HandoverClient? = nil,
                       scan: Bool = true) async throws -> AppModel {
        if scan {
            let inv = try Fixtures.inventory("inventory-market.json")
            _ = try ScanStore(folder: folder).save(
                InventorySnapshot(inventory: inv, raw: try Fixtures.data("inventory-market.json")))
        }
        if let cache { try MarketStore(folder: folder).save(try Fixtures.market(cache).report) }
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: handover, presentations: steadyCoordinator(), market: market,
                         marketStore: MarketStore(folder: folder))
        await m.start()
        return m
    }

    private func scripted() throws -> ScriptedRunner {
        ScriptedRunner([try Fixtures.inventory("inventory-market.json")])
    }

    @Test func store_round_trips_and_deletes() throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let store = MarketStore(folder: folder)
        #expect(store.load() == nil)
        let report = try Fixtures.market("market-add.json").report
        try store.save(report)
        #expect(store.load() == report)
        try store.delete()
        #expect(store.load() == nil)
    }

    @Test func launch_runs_no_market_command_and_loads_cache() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let runner = try scripted()
        let m = try await model(runner, market, folder, cache: "market-add.json")
        #expect(market.calls.isEmpty && runner.calls.isEmpty)
        #expect(m.marketReport == (try Fixtures.market("market-add.json").report))
        #expect(m.marketplaceVisible)
        // Launch wrote nothing new: only the files the test itself saved.
        let names = ((try? FileManager.default.contentsOfDirectory(atPath: folder.url.path)) ?? []).sorted()
        #expect(names == ["last-inventory.json", "market-list.json"])
    }

    @Test func marketplace_hidden_with_full_runner() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let m = try await model(try scripted(), try FakeMarketClient(), folder, handover: h)
        #expect(!m.managementAllowed && !m.marketplaceVisible)
        await m.install([proofreadItem])
        #expect(m.marketReport == nil)
    }

    @Test func marketplace_hidden_without_market_client_or_results() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let none = try await model(try scripted(), nil, folder)
        #expect(!none.marketplaceVisible)
        let folder2 = tempFolder(); defer { cleanUp(folder2) }
        let welcome = try await model(try scripted(), try FakeMarketClient(), folder2, scan: false)
        #expect(!welcome.marketplaceVisible)
    }

    @Test func add_saves_report_and_shows_source() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try scripted(), market, folder)
        m.requestAddRepository()
        #expect(m.presentations.current?.presentation == .addRepository)
        await m.addRepository("  scenery-fixtures/market-demo ")
        #expect(market.calls == [.add("scenery-fixtures/market-demo")])
        #expect(m.marketReport?.sources.map(\.id) == [repo])
        #expect(MarketStore(folder: folder).load()?.sources.map(\.id) == [repo])
        #expect(m.marketSourceID == repo)
        #expect(m.addRepositoryError == nil && m.addRepositoryProgress == nil && !m.isBusy)
        #expect(m.presentations.current == nil)
    }

    @Test func add_error_stays_in_sheet() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(add: "market-add-not-found.json")
        let m = try await model(try scripted(), market, folder)
        m.requestAddRepository()
        await m.addRepository("scenery-fixtures/missing")
        let message = try Fixtures.market("market-add-not-found.json").report.results[0].message
        #expect(m.addRepositoryError == message)
        #expect(m.presentations.current?.presentation == .addRepository)
        #expect(m.marketSourceID == nil)
        // A thrown runner error is shown the same way.
        market.addResult = .failure(.timedOut(command: "market"))
        await m.addRepository("a/b")
        #expect(m.addRepositoryError == Copy.message(for: .timedOut(command: "market")))
    }

    @Test func cancel_during_the_download_stops_the_command_and_returns_the_sheet_to_idle() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let seen = CancelSeen()
        market.gate = {
            // Holds the command open until the task running it is cancelled.
            for _ in 0..<600 where !Task.isCancelled { try? await Task.sleep(nanoseconds: 5_000_000) }
            if Task.isCancelled { seen.mark() }
        }
        let m = try await model(try scripted(), market, folder)
        m.requestAddRepository()
        let add = Task { await m.addRepository("a/b") }
        for _ in 0..<400 where !m.isBusy { try await Task.sleep(nanoseconds: 5_000_000) }
        #expect(m.isBusy && m.addRepositoryProgress != nil)
        m.cancelAddRepository()
        await add.value
        #expect(seen.value, "the running command was cancelled (the process gets SIGTERM)")
        #expect(m.presentations.current == nil)
        #expect(m.addRepositoryError == nil && m.addRepositoryProgress == nil && !m.isBusy)
        #expect(m.error == nil)
        // The sheet works again afterwards.
        market.gate = nil
        m.requestAddRepository()
        await m.addRepository("a/b")
        #expect(m.marketSourceID == repo)
    }

    @Test func blank_add_is_ignored() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try scripted(), market, folder)
        await m.addRepository("   ")
        #expect(market.calls.isEmpty)
    }

    @Test func install_with_findings_asks_then_installs_with_accept() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-findings.json", "market-install-accepted.json"])
        let runner = try scripted()
        let m = try await model(runner, market, folder, cache: "market-add.json")
        await m.install([fetcherItem])
        #expect(market.calls == [.install([fetcherItem], false)])
        guard case .installFindings(let items) = m.presentations.current?.presentation else {
            Issue.record("no findings sheet"); return
        }
        #expect(items.map(\.id) == [fetcherItem])
        #expect(runner.calls.isEmpty, "nothing installed, no rescan")
        await m.confirmInstallAnyway()
        #expect(market.calls.last == .install([fetcherItem], true))
        #expect(m.presentations.current == nil)
        #expect(runner.calls == [.inventory])
        #expect(m.marketReport?.sources[0].items.first { $0.id == proofreadItem }?.installed != nil)
    }

    @Test func accepted_install_is_not_turned_off_by_refresh() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-findings.json", "market-install-accepted.json"])
        let runner = try scripted()
        let m = try await model(runner, market, folder, cache: "market-add.json")
        await m.install([fetcherItem])
        await m.confirmInstallAnyway()
        await m.adoptAll()
        #expect(!runner.calls.contains { if case .disable = $0 { return true } else { return false } })
        // Saved to app-state.json, so a relaunch keeps it.
        #expect(AppStateStore(folder: folder).load().acceptedFailing["skill:shared:fetcher"]
                == "ad2d90f9abaf75aba048c12899a76d283d980b62be77a5ce4584712cfbde15c2")
    }

    @Test func without_accept_refresh_turns_the_failing_skill_off() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        // The fixture is the Mac after `--accept-findings`; take that away.
        var inv = try Fixtures.inventory("inventory-market.json")
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.map { item in
            guard let src = item.source, item.id == "skill:shared:fetcher" else { return item }
            return InventoryItem(
                id: item.id, kind: item.kind, client: item.client, name: item.name, path: item.path,
                contentHash: item.contentHash, state: item.state, enabled: item.enabled,
                marketplace: item.marketplace, protected: item.protected, paidOnly: item.paidOnly, check: item.check,
                source: InventorySource(origin: src.origin, repo: src.repo, commit: src.commit, itemId: src.itemId,
                                        acceptedFindings: false, acceptedContentHash: nil))
        })
        let runner = ScriptedRunner([inv])
        let m = try await model(runner, try FakeMarketClient(), folder)
        await m.adoptAll()
        #expect(runner.calls.contains(.disable(["skill:shared:fetcher"])))
    }

    @Test func a_skill_accepted_on_the_command_line_stays_on_after_refresh() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = try scripted()
        let m = try await model(runner, try FakeMarketClient(), folder)
        await m.adoptAll()
        #expect(!runner.calls.contains { if case .disable = $0 { return true } else { return false } })
    }

    @Test func cancel_install_anyway_installs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-findings.json"])
        let m = try await model(try scripted(), market, folder, cache: "market-add.json")
        await m.install([fetcherItem])
        m.cancelInstallAnyway()
        #expect(m.presentations.current == nil)
        await m.confirmInstallAnyway()
        #expect(market.calls == [.install([fetcherItem], false)])
    }

    @Test func name_taken_shows_message() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-name-taken.json"])
        let runner = try scripted()
        let m = try await model(runner, market, folder, cache: "market-add.json")
        await m.install([notesItem])
        let message = try Fixtures.market("market-install-name-taken.json").report.results[0].message
        #expect(m.actionMessage == message)
        #expect(runner.calls.isEmpty)
    }

    @Test func update_and_uninstall_rescan_once() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let runner = try scripted()
        let m = try await model(runner, market, folder, cache: "market-add.json")
        await m.update([proofreadItem])
        #expect(market.calls == [.update([proofreadItem], false)])
        #expect(runner.calls == [.inventory])
        await m.uninstall([fetcherItem])
        #expect(market.calls.last == .uninstall([fetcherItem]))
        #expect(runner.calls == [.inventory, .inventory])
    }

    @Test func refresh_runs_market_list_after_adoption() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(list: "market-refresh.json")
        let runner = try scripted()
        let m = try await model(runner, market, folder, cache: "market-add.json")
        await m.adoptAll()
        #expect(market.calls == [.list])
        #expect(m.marketReport?.sources[0].commit == "89abcdef0123456789abcdef0123456789abcdef")
    }

    @Test func refresh_repository_and_remove() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try scripted(), market, folder, cache: "market-add.json")
        m.showRepository(repo)
        #expect(m.marketSourceID == repo)
        await m.refreshRepository(repo)
        #expect(market.calls == [.refresh(repo)])
        #expect(m.marketReport?.sources[0].commit == "89abcdef0123456789abcdef0123456789abcdef")
        m.requestRemoveRepository(repo)
        #expect(m.presentations.current?.presentation == .removeRepositoryConfirm(repo))
        await m.confirmRemoveRepository()
        #expect(market.calls.last == .remove(repo))
        #expect(m.marketSourceID == nil)
        #expect(m.presentations.current == nil)
    }

    @Test func restore_forgets_market_cache() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(try scripted(), try FakeMarketClient(), folder, cache: "market-add.json")
        m.showRepository(repo)
        await m.restore()
        #expect(m.marketReport == nil && m.marketSourceID == nil)
        #expect(MarketStore(folder: folder).load() == nil)
    }

    @Test func second_action_while_busy_is_ignored() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let release = MarketGate()
        market.gate = { await release.wait() }
        let m = try await model(try scripted(), market, folder, cache: "market-add.json")
        let first = Task { await m.install([proofreadItem]) }
        #expect(await eventually { m.isBusy })
        await m.install([notesItem])
        await m.uninstall([fetcherItem])
        await m.refreshRepository(repo)
        #expect(market.calls == [.install([proofreadItem], false)])
        await release.open()
        await first.value
    }

    @Test func catalog_rows_plugins_first_and_buttons() async throws {
        let report = try Fixtures.market("market-add.json").report
        let rows = CatalogPresenter.rows(report.sources[0])
        #expect(rows.first?.kindLabel == Copy.text(.catalogKindPlugin))
        let plugins = rows.prefix { $0.kindLabel == Copy.text(.catalogKindPlugin) }
        #expect(plugins.count == 2 && plugins.allSatisfy { $0.button == .none && !$0.selectable })
        func row(_ name: String) throws -> CatalogRow { try #require(rows.first { $0.name == name }) }
        #expect(try row("writing").button == .none)
        #expect(try row("proofread").button == .install)
        #expect(try row("proofread").selectable)
        #expect(try row("notes").button == .nameTaken)
        let fetcher = try row("fetcher")
        #expect(fetcher.failing && fetcher.worst == .critical && fetcher.button == .install)
        #expect(try !row("proofread").failing)
        let skills = rows.drop { $0.kindLabel == Copy.text(.catalogKindPlugin) }
        #expect(skills.map(\.name) == ["fetcher", "notes", "proofread"])
        let refreshed = CatalogPresenter.rows(try Fixtures.market("market-refresh.json").report.sources[0])
        #expect(refreshed.first { $0.name == "proofread" }?.button == .update)
        let installed = CatalogPresenter.rows(try Fixtures.market("market-install.json").report.sources[0])
        #expect(installed.first { $0.name == "proofread" }?.button == .installed)
        #expect(installed.first { $0.name == "proofread" }?.selectable == false)
    }

    @Test func catalog_detail_of_plugin_lists_member_skills_and_mcp_first() async throws {
        let source = try Fixtures.market("market-add.json").report.sources[0]
        let d = try #require(CatalogPresenter.detail(pluginItem, in: source))
        #expect(d.repoLine == "\(repo) at 0123456")
        #expect(d.installsTo == Copy.text(.catalogPluginLater))
        #expect(d.memberSkills.map(\.name) == ["proofread"])
        #expect(d.contents.map(\.label) == [Copy.text(.catalogCountCommands), Copy.text(.catalogCountAgents),
                                            Copy.text(.catalogCountSkills), Copy.text(.catalogCountHooks),
                                            Copy.text(.catalogCountMcp)])
        #expect(d.contents.map(\.count) == [1, 0, 1, 0, 1])
        #expect(CatalogPresenter.detail("nope", in: source) == nil)
    }

    @Test func catalog_detail_of_skill_notes_and_findings() async throws {
        let source = try Fixtures.market("market-add.json").report.sources[0]
        let fetcher = try #require(CatalogPresenter.detail(fetcherItem, in: source))
        #expect(fetcher.installsTo == Copy.text(.catalogInstallsToSkill))
        #expect(fetcher.findings.count == 1 && fetcher.findings[0].ruleId == "skill.download_and_execute")
        #expect(fetcher.findings[0].remediation.contains("pinned"))
        #expect(fetcher.contents.isEmpty && fetcher.memberSkills.isEmpty)
        let notes = try #require(CatalogPresenter.detail(notesItem, in: source))
        #expect(notes.note == Copy.text(.catalogNameTakenNote))
        let installed = try Fixtures.market("market-install.json").report.sources[0]
        #expect(CatalogPresenter.detail(proofreadItem, in: installed)?.note == Copy.text(.catalogUpdateHint))
    }

    @Test func rows_name_the_plugin_and_carry_the_reason() async throws {
        let rows = CatalogPresenter.rows(try Fixtures.market("market-add.json").report.sources[0])
        #expect(rows.first { $0.name == "proofread" }?.inPlugin == "writing")
        #expect(rows.first { $0.name == "fetcher" }?.inPlugin == nil)
        #expect(rows.first { $0.name == "notes" }?.reason == Copy.text(.catalogNameTakenNote))
        // A plugin from another repository is not supported and says why; one that lists contents has no reason.
        #expect(rows.first { $0.name == "elsewhere" }?.reason == CatalogPresenter.reasonText("external_source"))
        #expect(rows.first { $0.name == "writing" }?.reason == nil)
        #expect(rows.first { $0.name == "fetcher" }?.reason == nil)
    }

    @Test func reasons_have_plain_text_and_unknown_is_generic() async throws {
        for reason in ["invalid_name", "has_symlink", "external_source", "unsupported_source", "source_missing",
                       "root_skill_too_large", "root_skill_in_plugin_repo", "plugin_install_later", "something_new"] {
            let text = CatalogPresenter.reasonText(reason)
            #expect(!text.isEmpty, "\(reason)")
        }
        #expect(CatalogPresenter.reasonText("something_new") == Copy.text(.catalogReasonGeneric))
    }

    @Test func catalog_detail_page_opens_and_closes() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(try scripted(), try FakeMarketClient(), folder, cache: "market-add.json")
        m.showRepository(repo)
        m.showCatalogDetail(fetcherItem)
        #expect(m.catalogDetailItemID == fetcherItem && m.canGoBack)
        m.closeDetail()
        #expect(m.catalogDetailItemID == nil && !m.canGoBack)
        m.showCatalogDetail("market:nope")
        #expect(m.catalogDetailItemID == nil)
        m.showRepository(repo)
        m.sidebarSelection = .skills
        #expect(m.marketSourceID == nil)
    }

    @Test func market_selection_ticks_installable_rows() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(try scripted(), try FakeMarketClient(), folder, cache: "market-add.json")
        m.showRepository(repo)
        m.toggleMarketSelection(proofreadItem)
        m.toggleMarketSelection(pluginItem)   // a plugin has no action
        m.toggleMarketSelection(notesItem)    // name taken
        #expect(m.marketSelection == [proofreadItem])
        m.toggleMarketSelection(proofreadItem)
        #expect(m.marketSelection.isEmpty)
    }
}

/// Holds a fake command open until opened.
actor MarketGate {
    private var isOpen = false
    func wait() async { while !isOpen { try? await Task.sleep(nanoseconds: 2_000_000) } }
    func open() { isOpen = true }
}

private final class CancelSeen: @unchecked Sendable {
    private let lock = NSLock()
    private var seen = false
    func mark() { lock.lock(); seen = true; lock.unlock() }
    var value: Bool { lock.lock(); defer { lock.unlock() }; return seen }
}
