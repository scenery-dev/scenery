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
                       scan: Bool = true, inventory: String = "inventory-market.json") async throws -> AppModel {
        if scan {
            let inv = try Fixtures.inventory(inventory)
            _ = try ScanStore(folder: folder).save(
                InventorySnapshot(inventory: inv, raw: try Fixtures.data(inventory)))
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

    @Test func repository_link_opens_only_plain_github_addresses() {
        func source(_ url: String) -> MarketSource {
            MarketSource(id: repo, url: url, commit: "abc", fetchedAt: "", truncated: false,
                         skillsFound: 0, pluginsFound: 0, warnings: [], items: [])
        }
        #expect(source("https://github.com/\(repo)").webURL?.absoluteString == "https://github.com/\(repo)")
        for bad in ["http://github.com/a/b", "https://github.com.evil.test/a/b", "https://user@github.com/a/b",
                    "https://github.com:8443/a/b", "https://github.com/", "file:///etc/passwd", "x-app://github.com/a",
                    "", "not a url"] {
            #expect(source(bad).webURL == nil, "\(bad)")
        }
    }

    @Test func marketplace_hidden_with_full_runner() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let m = try await model(try scripted(), try FakeMarketClient(), folder, handover: h)
        #expect(!m.managementAllowed && !m.marketplaceVisible)
        await m.install([proofreadItem])
        #expect(m.marketReport == nil)
    }

    @Test func marketplace_row_selects_the_page_and_other_rows_leave_it() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(try scripted(), try FakeMarketClient(), folder, cache: "market-add.json")
        let repo = try #require(m.marketReport?.sources.first?.id)
        #expect(!m.marketplacePageShowing)
        m.selectSidebar(.marketplace)
        #expect(m.marketplacePageShowing && m.sidebarTarget == .marketplace)
        #expect(m.currentSource == nil && !m.catalogShowing)
        // A repository row opens its catalog and leaves the page.
        m.selectSidebar(.repository(repo))
        #expect(!m.marketplacePageShowing && m.sidebarTarget == .repository(repo))
        m.selectSidebar(.marketplace)
        #expect(m.marketplacePageShowing && m.currentSource == nil)
        // A category and Settings leave it too.
        m.selectSidebar(.category(.skills))
        #expect(!m.marketplacePageShowing && m.sidebarTarget == .category(.skills))
        m.selectSidebar(.marketplace)
        m.selectSidebar(.settings)
        #expect(!m.marketplacePageShowing && m.sidebarTarget == .settings)
        m.selectSidebar(.marketplace)
        #expect(!m.settingsShowing && m.marketplacePageShowing)
    }

    @Test func marketplace_target_is_ignored_when_the_marketplace_is_hidden() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let m = try await model(try scripted(), try FakeMarketClient(), folder, handover: h)
        m.selectSidebar(.category(.skills))
        m.selectSidebar(.marketplace)
        #expect(!m.marketplacePageShowing)
        #expect(m.sidebarTarget == .category(.skills))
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
        #expect(plugins.count == 2 && plugins.allSatisfy { !$0.selectable })
        func row(_ name: String) throws -> CatalogRow { try #require(rows.first { $0.name == name }) }
        // A plugin installs from its card: the row offers Install, but it is never ticked for a bulk install.
        #expect(try row("writing").button == .install)
        #expect(try row("elsewhere").button == .notSupported)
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
        #expect(d.installsTo == Copy.text(.catalogInstallsToPlugin))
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

// MARK: Plugins

private let writingRow = "plugin:shared:writing@scn-scenery-fixtures-market-demo"
private let riskyItem = "market:\(repo):plugin:risky"
private let riskyRow = "plugin:shared:risky@scn-scenery-fixtures-market-demo"
private let hookyItem = "market:\(repo):plugin:hooky"
private let elsewhereItem = "market:\(repo):plugin:elsewhere"

@MainActor
struct PluginModelTests {
    private let planID = pluginItem

    private func model(_ runner: RunnerClient, _ market: MarketClient, _ folder: AppFolder,
                       inventory: String = "inventory-market.json", cache: String = "market-add.json",
                       handover: HandoverClient? = nil) async throws -> AppModel {
        let inv = try Fixtures.inventory(inventory)
        _ = try ScanStore(folder: folder).save(InventorySnapshot(inventory: inv, raw: try Fixtures.data(inventory)))
        try MarketStore(folder: folder).save(try Fixtures.market(cache).report)
        let m = AppModel(runner: runner, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: handover, presentations: steadyCoordinator(), market: market,
                         marketStore: MarketStore(folder: folder))
        await m.start()
        m.showRepository(repo)
        return m
    }

    private func plain() throws -> ScriptedRunner { ScriptedRunner([try Fixtures.inventory("inventory-market.json")]) }

    @Test func opening_a_plugin_loads_its_plan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try plain(), market, folder)
        #expect(!m.pluginPlanLoading)
        m.showCatalogDetail(planID)
        #expect(m.pluginPlanLoading && m.pluginPlan == nil && m.pluginPlanError == nil)
        await m.pluginPlanSettled()
        #expect(!m.pluginPlanLoading)
        #expect(market.calls == [.plan(planID)])
        #expect(m.pluginPlan == (try Fixtures.market("market-plan.json").report.plan))
        m.closeDetail()
        #expect(m.pluginPlan == nil && !m.pluginPlanLoading)
        // A skill's page loads no plan.
        m.showCatalogDetail(fetcherItem)
        await m.pluginPlanSettled()
        #expect(market.calls == [.plan(planID)] && m.pluginPlan == nil && !m.pluginPlanLoading)
    }

    @Test func a_failed_plan_shows_no_plan_and_a_message() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        market.planResult = .failure(.usage(stderr: "boom"))
        let m = try await model(try plain(), market, folder)
        m.showCatalogDetail(planID)
        await m.pluginPlanSettled()
        #expect(m.pluginPlan == nil && m.pluginPlanError != nil && !m.pluginPlanLoading)
    }

    @Test func a_plugin_that_cannot_be_installed_requests_no_plan() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try plain(), market, folder)
        m.showCatalogDetail(elsewhereItem)   // not supported: lives in another repository
        await m.pluginPlanSettled()
        #expect(m.catalogDetailItemID == elsewhereItem)
        #expect(market.calls.isEmpty && m.pluginPlan == nil && m.pluginPlanError == nil && !m.pluginPlanLoading)
        #expect(m.catalogDetail?.pluginActions == [])
    }

    @Test func catalog_install_on_plugin_opens_detail_not_install() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try plain(), market, folder)
        await m.install([planID])
        await m.pluginPlanSettled()
        #expect(m.catalogDetailItemID == planID)
        #expect(market.calls == [.plan(planID)], "no install ran")
    }

    @Test func catalog_update_on_plugin_opens_the_card_and_updates_only_on_confirmation() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let m = try await model(try plain(), market, folder, cache: "market-list-plugin-update.json")
        market.planResult = .success(try Fixtures.market("market-plan-installed.json"))
        #expect(m.catalogDetail == nil)
        await m.update([planID])
        await m.pluginPlanSettled()
        #expect(m.catalogDetailItemID == planID)
        #expect(market.calls == [.plan(planID)], "no update ran")
        #expect(m.catalogDetail?.pluginActions == [.update, .finishInstall])
        // The user's click on the card's Update runs it.
        await m.runPluginCardAction(.update)
        #expect(market.calls.contains(.update([planID], false)))
        // A skill keeps the direct update.
        await m.update([proofreadItem])
        #expect(market.calls.contains(.update([proofreadItem], false)))
    }

    @Test func the_installed_rows_update_opens_the_card_too() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(list: "market-list-plugin-update.json")
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let m = try await model(runner, market, folder, inventory: "inventory-market-plugin.json",
                                cache: "market-list-plugin-update.json")
        let ran = await m.perform(.update, on: [writingRow])
        await m.pluginPlanSettled()
        #expect(!ran && m.catalogDetailItemID == planID && m.marketSourceID == repo)
        #expect(market.calls == [.plan(planID)])
    }

    @Test func the_card_offers_install_update_or_finish_install_by_state() throws {
        func actions(_ file: String, _ id: String) throws -> [PluginCardAction] {
            let source = try #require(try Fixtures.market(file).report.sources.first)
            return try #require(CatalogPresenter.detail(id, in: source)).pluginActions
        }
        #expect(try actions("market-plan.json", planID) == [.install])
        #expect(try actions("market-list-plugin-update.json", planID) == [.update, .finishInstall])
        #expect(try actions("market-list-missing-clients.json", planID) == [.finishInstall])
        #expect(try actions("market-install-plugin.json", planID) == [])
        #expect(try actions("market-add.json", elsewhereItem) == [])
        // A skill's page has none.
        #expect(try actions("market-add.json", fetcherItem) == [])
    }

    @Test func install_plugin_with_findings_asks_then_accepts() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin-findings.json", "market-install-plugin-accepted.json"])
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin-accepted.json")])
        let m = try await model(runner, market, folder, inventory: "inventory-market-plugin-accepted.json",
                                cache: "market-install-plugin-accepted.json")
        await m.installPlugin(riskyItem)
        guard case .installFindings(let items) = m.presentations.current?.presentation else {
            Issue.record("no findings sheet"); return
        }
        #expect(items.map(\.id) == [riskyItem])
        #expect(market.calls == [.install([riskyItem], false)] && runner.calls.isEmpty)
        await m.confirmInstallAnyway()
        #expect(market.calls.contains(.install([riskyItem], true)))
        #expect(m.presentations.current == nil)
        // Remembered against the inventory's own hash, not the catalog's.
        let hash = try #require(try Fixtures.inventory("inventory-market-plugin-accepted.json").items.first { $0.id == riskyRow }?.contentHash)
        #expect(AppStateStore(folder: folder).load().acceptedFailing[riskyRow] == hash)
        #expect(hash != "c8a8eeddd66041dd50370ccc81f9d7e3f7b95921672715c464ad32cb8524ba52", "the catalog hash is a different fingerprint")
    }

    @Test func a_plugin_missing_from_the_rescan_is_not_remembered_with_the_catalog_hash() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin-findings.json", "market-install-plugin-accepted.json"])
        // The rescan does not list the plugin.
        let runner = try plain()
        let m = try await model(runner, market, folder, cache: "market-install-plugin-accepted.json")
        await m.installPlugin(riskyItem)
        await m.confirmInstallAnyway()
        #expect(market.calls.contains(.install([riskyItem], true)))
        #expect(AppStateStore(folder: folder).load().acceptedFailing.isEmpty)
    }

    /// The scan the runner shows for the accepted plugin, with the runner's own acceptance taken out so only
    /// the app's `acceptedFailing` can keep it on.
    private func riskyScan(hash: String) throws -> Inventory {
        let base = try Fixtures.inventory("inventory-market-plugin-accepted.json")
        let p = try #require(base.items.first { $0.id == riskyRow })
        let src = try #require(p.source)
        let item = InventoryItem(
            id: p.id, kind: p.kind, client: p.client, name: p.name, path: p.path, contentHash: hash, state: .managed,
            enabled: true, marketplace: p.marketplace, protected: false, paidOnly: false, check: p.check,
            source: InventorySource(origin: src.origin, repo: src.repo, commit: src.commit, itemId: src.itemId,
                                    acceptedFindings: nil, acceptedContentHash: nil),
            clients: p.clients, parts: p.parts)
        return Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: base.scannedAt, items: [item])
    }

    @Test func an_accepted_plugin_stays_on_until_its_content_changes_then_turns_off_as_one_item() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin-findings.json", "market-install-plugin-accepted.json"])
        let runner = ScriptedRunner([try riskyScan(hash: "h1")])
        let m = try await model(runner, market, folder, inventory: "inventory-market-plugin-accepted.json",
                                cache: "market-install-plugin-accepted.json")
        await m.installPlugin(riskyItem)
        await m.confirmInstallAnyway()
        #expect(AppStateStore(folder: folder).load().acceptedFailing[riskyRow] == "h1")
        func disables() -> [[String]] {
            runner.calls.compactMap { if case .disable(let ids) = $0 { return ids } else { return nil } }
        }
        await m.adoptAll()
        #expect(disables().isEmpty, "accepted with Install anyway: left on")
        // Its content changes and it still fails.
        runner.inventories = [try riskyScan(hash: "h2")]
        await m.adoptAll()
        #expect(disables() == [[riskyRow]], "one item, by the plugin id; no part skill is named")
    }

    @Test func install_plugin_stores_client_results_and_rescans_once() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin.json"], update: "market-update-plugin.json")
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let m = try await model(runner, market, folder)
        await m.installPlugin(planID)
        #expect(market.calls == [.install([planID], false), .list])
        #expect(runner.calls == [.inventory])
        let results = try #require(m.pluginResults[planID])
        #expect(results.count == 8 && results[0].client == .claudeCode && results[0].result == "installed")
        await m.updatePlugin(planID)
        #expect(market.calls.contains(.update([planID], false)))
        #expect(m.pluginResults[planID]?.map(\.result).prefix(2) == ["installed", "installed"])
        await m.uninstall([planID])
        #expect(m.pluginResults[planID] == nil)
    }

    @Test func finish_install_shows_up_to_date_and_the_new_client() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin-finish.json"])
        let m = try await model(ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")]), market, folder,
                                cache: "market-list-missing-clients.json")
        #expect(m.catalogDetail == nil)
        await m.installPlugin(planID)
        let lines = PluginCardPresenter.resultLines(try #require(m.pluginResults[planID]))
        #expect(lines[0].status == Copy.text(.pluginResultUpToDate) && lines[0].muted)
        #expect(lines[1].status == Copy.text(.pluginResultInstalled) && !lines[1].muted)
    }

    @Test func after_an_install_the_open_card_reads_the_plan_again() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin.json"])
        let m = try await model(ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")]), market, folder)
        m.showCatalogDetail(planID)
        await m.pluginPlanSettled()
        #expect(m.pluginPlan?.clients[0].summary == .everything)
        // After the install the catalog is read again (`list`): the plan is read for that.
        market.planResult = .success(try Fixtures.plan("market-plan-installed.json", alignedTo: "market-add.json"))
        await m.runPluginCardAction(.install)
        #expect(market.calls == [.plan(planID), .install([planID], false), .list, .plan(planID)])
        #expect(m.pluginPlan?.clients[0].summary == .installed && !m.pluginPlanLoading)
        #expect(m.pluginResults[planID] != nil)
    }

    @Test func plugins_are_not_bulk_selectable() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await model(try plain(), try FakeMarketClient(), folder)
        m.toggleMarketSelection(planID)
        #expect(m.marketSelection.isEmpty)
        m.selectAllMarketRows()
        #expect(!m.marketSelection.contains(planID))
    }

    // MARK: The installed plugin's one row

    @Test func shared_plugin_remove_uses_market_uninstall() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient()
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let m = try await model(runner, market, folder, inventory: "inventory-market-plugin.json")
        await m.perform(.remove, on: [writingRow])
        #expect(market.calls == [.uninstall([planID])])
        #expect(!runner.calls.contains { if case .remove = $0 { return true } else { return false } })
        // A plugin Scenery installed offers Remove, not Disable.
        await m.perform(.turnOff, on: [writingRow])
        #expect(!runner.calls.contains { if case .disable = $0 { return true } else { return false } })
    }

    private func rows(_ m: AppModel) throws -> [RowPresentation] {
        let inv = try #require(m.saved?.snapshot.inventory)
        return ResultsSections.rows(inv, managementAllowed: m.managementAllowed, market: m.pluginMarketIndex)
    }

    @Test func the_row_offers_update_and_finish_install_from_the_catalog() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let update = try await model(runner, try FakeMarketClient(), folder, inventory: "inventory-market-plugin.json",
                                     cache: "market-list-plugin-update.json")
        #expect(try rows(update).first { $0.id == writingRow }?.actions == [.remove, .update, .finishInstall])
        let folder2 = tempFolder(); defer { cleanUp(folder2) }
        let market = try FakeMarketClient(install: ["market-install-plugin-finish.json"])
        let finish = try await model(runner, market, folder2, inventory: "inventory-market-plugin.json",
                                     cache: "market-list-missing-clients.json")
        #expect(try rows(finish).first { $0.id == writingRow }?.actions == [.remove, .finishInstall])
        // The recorded plan carries the hash of its own recording; the card shows only one that matches the catalog.
        market.planResult = .success(try Fixtures.plan("market-plan.json", alignedTo: "market-list-missing-clients.json"))
        // Finish install opens the card with a fresh plan and runs nothing until the card's button is used.
        let ran = await finish.perform(.finishInstall, on: [writingRow])
        await finish.pluginPlanSettled()
        #expect(!ran && finish.catalogDetailItemID == planID && market.calls == [.plan(planID)])
        await finish.runPluginCardAction(.finishInstall)
        #expect(market.calls.contains(.install([planID], false)))
    }

    @Test func results_belong_to_one_visit_to_the_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(install: ["market-install-plugin.json"])
        let m = try await model(ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")]), market, folder)
        m.showCatalogDetail(planID)
        await m.pluginPlanSettled()
        await m.runPluginCardAction(.install)
        #expect(m.pluginResults[planID] != nil)
        // Leaving and opening the page again starts from the plan, not from the old result.
        m.closeDetail()
        m.showCatalogDetail(planID)
        #expect(m.pluginResults[planID] == nil)
    }

    @Test func a_full_runner_makes_the_plugin_row_read_only() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let h = FakeHandoverClient(status: .success(makeStatus(presence: .fullRunner, installKind: .brew)))
        let market = try FakeMarketClient()
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let m = try await model(runner, market, folder, inventory: "inventory-market-plugin.json",
                                cache: "market-list-plugin-update.json", handover: h)
        #expect(!m.managementAllowed && !m.marketplaceVisible)
        #expect(m.pluginMarketIndex.isEmpty)
        #expect(try rows(m).first { $0.id == writingRow }?.actions == [])
        for action in [RowAction.turnOff, .remove, .update, .finishInstall] {
            #expect(await m.perform(action, on: [writingRow]) == false)
        }
        #expect(market.calls.isEmpty)
        #expect(!runner.calls.contains { if case .remove = $0 { return true } else { return false } })
    }

    @Test func the_card_has_one_button_by_entry_path() async throws {
        // Arriving generically: Install for a new plugin, Update when one is waiting.
        let f1 = tempFolder(); defer { cleanUp(f1) }
        let fresh = try await model(try plain(), try FakeMarketClient(), f1, cache: "market-plan.json")
        fresh.showCatalogDetail(planID)
        await fresh.pluginPlanSettled()
        #expect(fresh.pluginCardAction == .install)
        let f2 = tempFolder(); defer { cleanUp(f2) }
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let upd = try await model(runner, try FakeMarketClient(), f2, inventory: "inventory-market-plugin.json",
                                  cache: "market-list-plugin-update.json")
        upd.showCatalogDetail(planID)
        #expect(upd.pluginCardAction == .update)
        // From the row's Update.
        let f3 = tempFolder(); defer { cleanUp(f3) }
        let fromUpdate = try await model(runner, try FakeMarketClient(), f3, inventory: "inventory-market-plugin.json",
                                         cache: "market-list-plugin-update.json")
        _ = await fromUpdate.perform(.update, on: [writingRow])
        #expect(fromUpdate.pluginCardAction == .update)
        // From Finish install: Finish install when nothing is waiting, Update when an update is (the runner
        // refuses a finish on an outdated plugin).
        let f4 = tempFolder(); defer { cleanUp(f4) }
        let fromFinish = try await model(runner, try FakeMarketClient(), f4, inventory: "inventory-market-plugin.json",
                                         cache: "market-list-missing-clients.json")
        _ = await fromFinish.perform(.finishInstall, on: [writingRow])
        #expect(fromFinish.pluginCardAction == .finishInstall && fromFinish.pluginCardIntent == .finishInstall)
        let f5 = tempFolder(); defer { cleanUp(f5) }
        let both = try await model(runner, try FakeMarketClient(), f5, inventory: "inventory-market-plugin.json",
                                   cache: "market-list-plugin-update.json")
        _ = await both.perform(.finishInstall, on: [writingRow])
        #expect(both.pluginCardAction == .update)
    }

    @Test func after_the_action_the_reloaded_state_decides_the_next_button() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let market = try FakeMarketClient(list: "market-list-missing-clients.json", update: "market-update-plugin.json")
        let runner = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin.json")])
        let m = try await model(runner, market, folder, inventory: "inventory-market-plugin.json",
                                cache: "market-list-plugin-update.json")
        market.planResult = .success(try Fixtures.market("market-plan-installed.json"))
        _ = await m.perform(.update, on: [writingRow])
        await m.pluginPlanSettled()
        #expect(m.pluginCardAction == .update)
        await m.runPluginCardAction(.update)
        #expect(m.pluginCardIntent == nil)
        #expect(m.pluginCardAction == .finishInstall)
    }

    @Test func adoption_turns_off_failing_market_plugin_unless_accepted() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let runner = ScriptedRunner([try riskyScan(hash: "h1")])
        let m = try await model(runner, try FakeMarketClient(), folder, inventory: "inventory-market-plugin-accepted.json",
                                cache: "market-install-plugin-accepted.json")
        await m.adoptAll()
        let disables = runner.calls.compactMap { call -> [String]? in if case .disable(let ids) = call { return ids } else { return nil } }
        #expect(disables == [[riskyRow]])
        // The runner's own acceptance (still matching this content) keeps it on.
        let folder2 = tempFolder(); defer { cleanUp(folder2) }
        let kept = ScriptedRunner([try Fixtures.inventory("inventory-market-plugin-accepted.json")])
        let m2 = try await model(kept, try FakeMarketClient(), folder2, inventory: "inventory-market-plugin-accepted.json",
                                 cache: "market-install-plugin-accepted.json")
        await m2.adoptAll()
        #expect(!kept.calls.contains { if case .disable = $0 { return true } else { return false } })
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
