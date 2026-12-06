import Foundation

/// The Marketplace: linked GitHub repositories, their catalogs, and install, update and uninstall of
/// single skills. Free mode only. Launching runs none of this; the catalog shown first is the cache.
extension AppModel {
    // MARK: What is on screen

    /// The Marketplace sidebar group and every market action: on the results screen, free mode only.
    public var marketplaceVisible: Bool { market != nil && managementAllowed && resultsShowing }

    /// The linked repository whose catalog is the screen.
    public var currentSource: MarketSource? {
        guard let id = marketSourceID else { return nil }
        return marketReport?.sources.first { $0.id == id }
    }

    /// A repository's catalog replaces the results table.
    public var catalogShowing: Bool { marketplaceVisible && currentSource != nil }

    public var catalogRows: [CatalogRow] { currentSource.map(CatalogPresenter.rows) ?? [] }

    /// The open catalog detail page, or nil when none is open or the item is gone.
    public var catalogDetail: CatalogDetail? {
        guard let source = currentSource, let id = catalogDetailItemID else { return nil }
        return CatalogPresenter.detail(id, in: source)
    }

    public var catalogDetailShowing: Bool { catalogShowing && catalogDetail != nil }

    /// Add Repository (menu item): the sidebar group is there, nothing running, no sheet showing.
    public var canAddRepository: Bool { marketplaceVisible && !isBusy && !presentationActive }

    /// Refresh Repository (menu item): a repository's catalog is on screen.
    public var canRefreshRepository: Bool { canAddRepository && currentSource != nil }

    public func showRepository(_ id: String) {
        guard marketplaceVisible, marketReport?.sources.contains(where: { $0.id == id }) == true else { return }
        detailItemID = nil
        catalogDetailItemID = nil
        marketSelection = []
        marketSourceID = id
    }

    public func showCatalogDetail(_ id: String) {
        guard let source = currentSource, source.items.contains(where: { $0.id == id }) else { return }
        catalogDetailItemID = id
    }

    // MARK: Ticked rows

    private var selectableMarketIDs: [String] { catalogRows.filter(\.selectable).map(\.id) }

    public var marketSelectionState: SelectionState {
        let n = marketSelection.intersection(selectableMarketIDs).count
        if n == 0 { return .none }
        return n == selectableMarketIDs.count ? .all : .some
    }

    /// Ticks or unticks a row that offers Install or Update; any other id is ignored.
    public func toggleMarketSelection(_ id: String) {
        if marketSelection.contains(id) { marketSelection.remove(id) }
        else if selectableMarketIDs.contains(id) { marketSelection.insert(id) }
    }

    public func selectAllMarketRows() { marketSelection.formUnion(selectableMarketIDs) }

    public func clearMarketSelection() { marketSelection = [] }

    // MARK: Cache

    /// Shows a report and keeps it for the next launch. A refusal (a full runner) is never kept.
    func applyMarket(_ report: MarketReport) {
        try? marketStore?.save(report)
        marketReport = report
        if marketSourceID != nil && currentSource == nil { marketSourceID = nil }
        if catalogDetailItemID != nil && catalogDetail == nil { catalogDetailItemID = nil }
        let keep = Set(selectableMarketIDs)
        if !marketSelection.isSubset(of: keep) { marketSelection = marketSelection.intersection(keep) }
    }

    /// After Restore original setup: the market cache and everything on screen from it.
    func forgetMarket() {
        try? marketStore?.delete()
        marketReport = nil
        marketSourceID = nil
        catalogDetailItemID = nil
        marketSelection = []
        pendingInstallAnyway = nil
        addRepositoryError = nil
    }

    /// The end of Get started and Refresh: one offline `market list`, so the catalog matches what is installed.
    func refreshMarketCatalog() async {
        guard marketplaceVisible, let market else { return }
        guard let result = try? await market.marketList(), result.report.results.first?.result != .refused else { return }
        applyMarket(result.report)
    }

    // MARK: Running one command

    /// One runner command at a time. Runs `command`, keeps its report, optionally rescans, and
    /// returns what came back (nil: ignored because something is running or the Marketplace is off).
    private func runMarket(rescanAfter outcomes: Set<MarketOutcome> = [],
                           _ command: (MarketClient) async throws -> MarketCommandResult)
        async -> Result<MarketCommandResult, RunnerError>? {
        guard let market, marketplaceVisible, !isBusy else { return nil }
        isBusy = true
        error = nil
        errorFromAdoption = false
        restoreInterrupted = false
        actionMessage = nil
        defer { isBusy = false }
        let result: MarketCommandResult
        do {
            result = try await command(market)
        } catch {
            // The runner may have changed things before it failed.
            if !outcomes.isEmpty, let fresh = try? await runner.inventory() { adopt(fresh) }
            return .failure((error as? RunnerError) ?? .launchFailed(error.localizedDescription))
        }
        lastPresence = result.report.presence
        if result.report.results.first?.result != .refused { applyMarket(result.report) }
        if result.report.results.contains(where: { outcomes.contains($0.result) }) {
            do {
                adopt(try await runner.inventory())
            } catch let e as RunnerError {
                self.error = e
            } catch {
                self.error = .launchFailed(error.localizedDescription)
            }
        }
        return .success(result)
    }

    private func showFailure(_ error: RunnerError) { self.error = error }

    /// The runner's own message for every result that did not go through (findings are asked about, not shown here).
    private func noteFailures(_ results: [MarketResult]) {
        let done: Set<MarketOutcome> = [.added, .refreshed, .upToDate, .removed, .installed, .updated, .uninstalled, .hasFindings]
        let messages = results.filter { !done.contains($0.result) }.map(\.message).filter { !$0.isEmpty }
        if !messages.isEmpty { actionMessage = messages.joined(separator: " ") }
    }

    // MARK: Add, refresh, remove

    public func requestAddRepository() {
        guard canAddRepository else { return }
        addRepositoryError = nil
        presentations.present(.addRepository)
    }

    /// Cancel or Escape. While the download runs this stops it: the task that
    /// runs `market add` is cancelled, which sends the process SIGTERM, and the
    /// sheet closes with no error. Whatever the killed run left in the runner's
    /// temp folder is cleaned by the next add or refresh.
    public func cancelAddRepository() {
        if let stop = addRepositoryStop {
            addRepositoryCancelled = true
            stop()
        } else if isBusy {
            return
        }
        presentations.dismiss(.addRepository)
        addRepositoryError = nil
    }

    /// `owner/repo` or any GitHub URL. A failure stays inside the sheet; a link closes it and opens the catalog.
    public func addRepository(_ input: String) async {
        let text = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard marketplaceVisible, !isBusy, !text.isEmpty else { return }
        addRepositoryError = nil
        addRepositoryCancelled = false
        addRepositoryProgress = Copy.format(.addRepositoryProgress, text)
        defer {
            addRepositoryProgress = nil
            addRepositoryStop = nil
            addRepositoryCancelled = false
        }
        // The command runs in a task of its own so Cancel can stop it.
        let task = Task { await runMarket({ try await $0.marketAdd(text) }) }
        addRepositoryStop = { task.cancel() }
        let outcome = await task.value
        if addRepositoryCancelled { return }
        switch outcome {
        case nil:
            return
        case .failure(let e):
            addRepositoryError = Copy.message(for: e)
        case .success(let result):
            let first = result.report.results.first
            if let first, first.result == .added || first.result == .upToDate {
                presentations.dismiss(.addRepository)
                showRepository(first.id)
            } else {
                addRepositoryError = first?.message ?? Copy.text(.errorUnreadable)
            }
        }
    }

    public func refreshRepository(_ id: String) async {
        switch await runMarket({ try await $0.marketRefresh(id) }) {
        case nil: return
        case .failure(let e): showFailure(e)
        case .success(let result): noteFailures(result.report.results)
        }
    }

    public func requestRemoveRepository(_ id: String) {
        guard !isBusy, marketplaceVisible else { return }
        presentations.present(.removeRepositoryConfirm(id))
    }

    /// Yes to the remove confirmation. The view passes the id it showed.
    public func confirmRemoveRepository(_ shownID: String? = nil) async {
        let pending: String? = {
            if case .removeRepositoryConfirm(let id) = presentations.current?.presentation { return id }
            return nil
        }()
        presentations.dismiss(.removeRepositoryConfirm)
        guard let id = shownID ?? pending else { return }
        switch await runMarket({ try await $0.marketRemove(id) }) {
        case nil: return
        case .failure(let e): showFailure(e)
        case .success(let result): noteFailures(result.report.results)
        }
    }

    // MARK: Install, update, uninstall

    public func install(_ ids: [String]) async {
        _ = await installOrUpdate(install: ids, update: [], accept: false)
    }

    public func update(_ ids: [String]) async {
        _ = await installOrUpdate(install: [], update: ids, accept: false)
    }

    /// Installs the ticked rows that can be installed and updates the ones that can be updated, then clears the ticks.
    public func installSelection() async {
        let byID = Dictionary((currentSource?.items ?? []).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let ids = marketSelection.sorted()
        let toInstall = ids.filter { byID[$0]?.state == .available }
        let toUpdate = ids.filter { byID[$0]?.state == .updateAvailable }
        if await installOrUpdate(install: toInstall, update: toUpdate, accept: false) { marketSelection = [] }
    }

    /// "Install anyway": the same ids again, accepting the findings the user just read.
    public func confirmInstallAnyway() async {
        guard let pending = pendingInstallAnyway else { return }
        pendingInstallAnyway = nil
        presentations.dismiss(.installFindings)
        _ = await installOrUpdate(install: pending.install, update: pending.update, accept: true)
    }

    public func cancelInstallAnyway() {
        pendingInstallAnyway = nil
        presentations.dismiss(.installFindings)
    }

    public func uninstall(_ ids: [String]) async {
        guard !ids.isEmpty else { return }
        switch await runMarket(rescanAfter: [.uninstalled], { try await $0.marketUninstall(ids) }) {
        case nil: return
        case .failure(let e): showFailure(e)
        case .success(let result): noteFailures(result.report.results)
        }
    }

    /// Returns whether a command ran.
    private func installOrUpdate(install: [String], update: [String], accept: Bool) async -> Bool {
        guard !(install + update).isEmpty else { return false }
        let outcome = await runMarket(rescanAfter: [.installed, .updated]) { client in
            var results: [MarketResult] = []
            var last: MarketCommandResult?
            if !install.isEmpty {
                let r = try await client.marketInstall(install, acceptFindings: accept)
                results += r.report.results
                last = r
            }
            if !update.isEmpty {
                let r = try await client.marketUpdate(update, acceptFindings: accept)
                results += r.report.results
                last = r
            }
            guard let last else { throw RunnerError.usage(stderr: "") }
            let r = last.report
            let exit = last.exitCode
            return MarketCommandResult(
                report: MarketReport(schema: r.schema, command: r.command, presence: r.presence,
                                     sources: r.sources, results: results), exitCode: exit)
        }
        switch outcome {
        case nil:
            return false
        case .failure(let e):
            showFailure(e)
            return true
        case .success(let result):
            let results = result.report.results
            if accept {
                // What the user accepted stays on: a Refresh does not turn it off while its content is unchanged.
                for r in results where (r.result == .installed || r.result == .updated) && !r.findings.isEmpty {
                    if let id = r.inventoryId { rememberAccepted(id, hash: r.contentHash ?? "") }
                }
            }
            let asking = results.filter { $0.result == .hasFindings }
            if !asking.isEmpty {
                let all = result.report.sources.flatMap(\.items)
                let items = asking.compactMap { r in all.first { $0.id == r.id } }
                if !items.isEmpty {
                    pendingInstallAnyway = (install: asking.map(\.id).filter(install.contains),
                                            update: asking.map(\.id).filter(update.contains))
                    presentations.present(.installFindings(items))
                }
            }
            noteFailures(results)
            return true
        }
    }
}
