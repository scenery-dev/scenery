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

    /// The open catalog's rows, by name. An item installed on this page shows Undo in place of Install.
    public var catalogRows: [CatalogRow] {
        ResultsSections.filter(currentSource.map { CatalogPresenter.rows($0, undoable: Set(installUndo.keys)) } ?? [],
                               query: searchText)
    }

    /// The catalog's rows before the toolbar search is applied.
    public var catalogRowsBeforeSearch: [CatalogRow] {
        currentSource.map { CatalogPresenter.rows($0, undoable: Set(installUndo.keys)) } ?? []
    }

    func pruneMarketSelection() {
        guard !marketSelection.isEmpty else { return }
        let keep = Set(catalogRows.map(\.id))
        if !marketSelection.isSubset(of: keep) { marketSelection = marketSelection.intersection(keep) }
    }

    /// The open catalog detail page, or nil when none is open or the item is gone.
    public var catalogDetail: CatalogDetail? {
        guard let source = currentSource, let id = catalogDetailItemID else { return nil }
        return CatalogPresenter.detail(id, in: source, undoable: Set(installUndo.keys))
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
        cardCameFromDetailID = nil
        clearPluginPlan()
        marketSelection = []
        selection = []  // the tool list's selection is not on this page
        forgetUndo()
        marketSourceID = id
    }

    /// Opens an item's page. A plugin's page also reads what installing it would do in each AI client
    /// (`pluginPlan`); `pluginPlanSettled()` waits for that.
    public func showCatalogDetail(_ id: String, intent: PluginCardAction? = nil) {
        guard let source = currentSource, let item = source.items.first(where: { $0.id == id }) else { return }
        clearPluginPlan()
        cardCameFromDetailID = nil
        // What the last install did belongs to the visit it happened in; a new visit starts from the plan.
        pluginResults[id] = nil
        pluginCardIntent = intent
        catalogDetailItemID = id
        // Only a plugin Scenery can install has a plan (not one from another repository, not contents-only).
        guard item.kind == "plugin", item.external == nil,
              [.available, .installed, .updateAvailable].contains(item.state), let market else { return }
        pluginPlanLoading = true
        planTask = Task { [weak self] in await self?.loadPluginPlan(id, market) }
    }

    /// Opens a plugin's card from anywhere (the installed table's Update): its repository, then its page.
    func openPluginCard(_ itemID: String, intent: PluginCardAction? = nil) {
        guard let source = marketReport?.sources.first(where: { $0.items.contains { $0.id == itemID } }) else { return }
        // Back returns to the installed page the user came from.
        let cameFrom = detailItemID
        if marketSourceID != source.id { showRepository(source.id) }
        showCatalogDetail(itemID, intent: intent)
        cardCameFromDetailID = cameFrom
    }

    /// Back from a plugin card that an installed page's Update or Finish install opened: that page again.
    /// Returns whether it did (otherwise the caller closes the card as usual).
    func returnToInstalledPage() -> Bool {
        guard let page = cardCameFromDetailID, catalogDetailItemID != nil else { return false }
        cardCameFromDetailID = nil
        catalogDetailItemID = nil
        clearPluginPlan()
        marketSourceID = nil
        detailItemID = page
        return true
    }

    /// The card's one button: what the user came for, or what the page's state offers (see
    /// `PluginCardPresenter.primaryAction`). After an action the intent is spent and the reloaded state decides.
    public var pluginCardAction: PluginCardAction? {
        catalogDetail.flatMap { PluginCardPresenter.primaryAction($0.pluginActions, intent: pluginCardIntent) }
    }

    /// The card's buttons: Install, Update and Finish install all run the plugin command, after the
    /// user read the plan on the page. Findings ask first.
    public func runPluginCardAction(_ action: PluginCardAction) async {
        guard let id = catalogDetailItemID else { return }
        // Only what the user was shown is installed: a plan that no longer matches the catalog entry is read
        // again instead (and the card asks once more).
        guard currentPluginPlan != nil else {
            reloadPluginPlan()
            return
        }
        switch action {
        case .install, .finishInstall: await installPlugin(id)
        case .update: await updatePlugin(id)
        }
        pluginCardIntent = nil
    }

    /// Waits until the plan the page asked for has loaded (or failed).
    public func pluginPlanSettled() async { await planTask?.value }

    /// The plan the card may show and act on: the one read for this page, and only while it still matches the
    /// catalog entry (same commit, same plugin hash). After a refresh that changed the plugin the old plan is
    /// not shown, so the card never offers a button for something the user did not read.
    public var currentPluginPlan: PluginPlan? {
        guard let plan = pluginPlan, let id = catalogDetailItemID, plan.itemId == id, let source = currentSource,
              let item = source.items.first(where: { $0.id == id }),
              plan.commit == source.commit, plan.contentHash == item.contentHash else { return nil }
        return plan
    }

    /// Clears the plan and reads it again for the open plugin card (nothing when no plugin card is open).
    func reloadPluginPlan() {
        guard let id = catalogDetailItemID, let item = currentSource?.items.first(where: { $0.id == id }),
              item.kind == "plugin", item.external == nil,
              [.available, .installed, .updateAvailable].contains(item.state), let market else { return }
        planTask?.cancel()
        pluginPlan = nil
        pluginPlanError = nil
        pluginPlanLoading = true
        planTask = Task { [weak self] in await self?.loadPluginPlan(id, market) }
    }

    /// What decides whether the plan on screen can still be right: the repository's commit and the item's
    /// hash and state (an install or an update moves them).
    private var openPluginSignature: String? {
        guard let id = catalogDetailItemID, let source = currentSource,
              let item = source.items.first(where: { $0.id == id }), item.kind == "plugin" else { return nil }
        return [source.commit, item.contentHash ?? "", item.state.rawValue, item.installed?.contentHash ?? "",
                (item.installed?.missingClients.map(\.rawValue) ?? []).joined(separator: ",")].joined(separator: "|")
    }

    func clearPluginPlan() {
        planTask?.cancel()
        planTask = nil
        pluginPlan = nil
        pluginPlanError = nil
        pluginPlanLoading = false
        pluginCardIntent = nil
    }

    private func loadPluginPlan(_ id: String, _ market: MarketClient) async {
        let result: Result<MarketCommandResult, Error>
        do { result = .success(try await market.marketPlan(id)) } catch { result = .failure(error) }
        // The page moved on while the runner worked.
        guard !Task.isCancelled, catalogDetailItemID == id else { return }
        pluginPlanLoading = false
        switch result {
        case .success(let r):
            lastPresence = r.report.presence
            if let plan = r.report.plan, plan.itemId == id {
                pluginPlan = plan
                pluginPlanError = nil
                // Read for another copy of the repository than the catalog on screen: not shown.
                if currentPluginPlan == nil {
                    pluginPlan = nil
                    pluginPlanError = Copy.text(.pluginPlanStale)
                }
            } else {
                pluginPlan = nil
                pluginPlanError = r.report.results.first?.message ?? Copy.text(.errorUnreadable)
            }
        case .failure(let e):
            pluginPlan = nil
            pluginPlanError = Copy.message(for: (e as? RunnerError) ?? .launchFailed(e.localizedDescription))
        }
    }

    /// What the catalog says about each installed plugin (update available, clients still missing).
    /// Empty unless the Marketplace is on: with a full runner nothing here can be acted on.
    public var pluginMarketIndex: [String: PluginMarketState] {
        marketplaceVisible ? (marketReport?.pluginMarketIndex ?? [:]) : [:]
    }

    // MARK: Selected rows

    /// The catalog's table is the screen (a repository is open, no item page over it).
    public var catalogTableShowing: Bool { catalogShowing && catalogDetail == nil && !catalogRows.isEmpty }

    /// The selected rows in list order, for the Tool menu and the row menu on a selection.
    public var selectedCatalogRowIDs: [String] { catalogRows.map(\.id).filter(marketSelection.contains) }

    /// Tool > Open and Tool > Install work on the catalog's selection.
    public var catalogToolMenuEnabled: Bool { catalogTableShowing && !marketSelection.isEmpty }

    /// Edit > Select All on the catalog.
    public func selectAllCatalogRows() { marketSelection = Set(catalogRows.map(\.id)) }

    private var catalogItemsByID: [String: CatalogItem] {
        Dictionary((currentSource?.items ?? []).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
    }

    /// The menu for these catalog rows (right-click, "..." and the Tool menu): Open, then what Install, Update or
    /// Undo does for them. Several rows: "Install (N)" over the skills among them that can be installed or
    /// updated, with an ellipsis when an update or a finding among them asks first.
    public func catalogMenuEntries(for ids: [String]) -> [RowMenuEntry] {
        guard !ids.isEmpty else { return [] }
        var out = [RowMenuEntry(.open, Copy.text(.rowMenuOpen))]
        let rows = Dictionary(catalogRows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        if ids.count == 1, let row = rows[ids[0]], let button = row.button {
            let action: RowMenuAction = button == .undo ? .undo : (button == .update ? .row(.update) : .install)
            out.append(.separator)
            out.append(RowMenuEntry(action, button.title, enabled: !isBusy))
        } else if ids.count > 1 {
            let plan = installPlan(ids)
            if plan.count > 0 {
                out.append(.separator)
                out.append(RowMenuEntry(.install, Copy.format(plan.asks ? .catalogInstallManyAsk : .catalogInstallMany, plan.count),
                                        enabled: !isBusy))
            }
        }
        return out
    }

    /// What Install does for several rows: the skills that are available or have an update.
    private func installPlan(_ ids: [String]) -> (install: [String], update: [String], count: Int, asks: Bool) {
        let items = catalogItemsByID
        let skills = ids.compactMap { items[$0] }.filter { $0.kind == "skill" }
        let install = skills.filter { $0.state == .available }.map(\.id)
        let update = skills.filter { $0.state == .updateAvailable }.map(\.id)
        // The ellipsis follows the single-row rule: an update or a finding among them asks first.
        let finding = Set(catalogRows.filter { $0.button == .installAsk }.map(\.id))
        let asks = !update.isEmpty || install.contains(where: finding.contains)
        return (install, update, install.count + update.count, asks)
    }

    /// One entry of a catalog row menu, run on these rows (ids in list order).
    public func performCatalogAction(_ action: RowMenuAction, ids: [String]) async {
        switch action {
        case .open: if let id = ids.first { showCatalogDetail(id) }
        case .install: await installRows(ids)
        case .row(.update): await update(ids)
        case .undo: for id in ids { await undoInstall(id) }
        default: break
        }
    }

    /// The Tool menu's entry on the catalog's selection.
    public func performCatalogSelection(_ action: RowMenuAction) async {
        await performCatalogAction(action, ids: selectedCatalogRowIDs)
    }

    /// Install on one row (a plugin opens its page; a skill installs at once) or on several (the skills among them).
    func installRows(_ ids: [String]) async {
        if ids.count == 1 {
            if catalogItemsByID[ids[0]]?.state == .updateAvailable { await update(ids) } else { await install(ids) }
            return
        }
        let plan = installPlan(ids)
        guard plan.count > 0, marketplaceVisible, !isBusy else { return }
        // A plugin installs from its own page: say so when the selection had some.
        let leftOut = ids.filter { catalogItemsByID[$0]?.kind == "plugin" }.count
        // An update among them cannot be undone: the whole run asks first.
        if !plan.update.isEmpty {
            pluginsLeftOut = leftOut
            presentations.present(.marketUpdateConfirm(MarketUpdateRequest(install: plan.install, update: plan.update,
                                                                           fromSelection: true)))
            return
        }
        if await installOrUpdate(install: plan.install, update: [], accept: false) { marketSelection = [] }
        noteLeftOutPlugins(leftOut)
    }

    /// One line after a bulk install that skipped plugins: how many, and where a plugin installs from.
    private func noteLeftOutPlugins(_ count: Int) {
        guard count > 0 else { return }
        let line = Copy.format(.catalogPluginsLeftOut, count)
        actionMessage = [actionMessage, line].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " ")
    }

    // MARK: Cache

    /// Shows a report and keeps it for the next launch. A refusal (a full runner) is never kept.
    /// `reloadsPlan`: the report may change what an open plugin card shows (a refresh, an add, a remove), so
    /// the plan is cleared and read again when the plugin's entry moved. Commands that reload it themselves
    /// (install, update) pass false.
    func applyMarket(_ report: MarketReport, reloadsPlan: Bool = false) {
        try? marketStore?.save(report)
        let before = openPluginSignature
        marketReport = report
        if marketSourceID != nil && currentSource == nil { marketSourceID = nil }
        if catalogDetailItemID != nil && catalogDetail == nil { catalogDetailItemID = nil; clearPluginPlan() }
        // The report changed under an open plugin card (a refresh, an install): the plan read from the old
        // one is cleared at once and read again.
        if reloadsPlan, let before, let now = openPluginSignature, before != now { reloadPluginPlan() }
        let keep = Set(catalogRows.map(\.id))
        if !marketSelection.isSubset(of: keep) { marketSelection = marketSelection.intersection(keep) }
        // An Undo is offered only while the item is still installed.
        if !installUndo.isEmpty {
            let installed = Set(report.sources.flatMap(\.items)
                .filter { $0.state == .installed || $0.state == .updateAvailable }.map(\.id))
            let kept = installUndo.filter { installed.contains($0.key) }
            if kept.count != installUndo.count { installUndo = kept }
        }
    }

    /// After Restore original setup: the market cache and everything on screen from it.
    func forgetMarket() {
        try? marketStore?.delete()
        marketReport = nil
        marketSourceID = nil
        catalogDetailItemID = nil
        cardCameFromDetailID = nil
        clearPluginPlan()
        pluginResults = [:]
        marketSelection = []
        pendingInstallAnyway = nil
        addRepositoryError = nil
        installUndo = [:]
    }

    /// The end of Get started and Refresh: one offline `market list`, so the catalog matches what is installed.
    func refreshMarketCatalog(reloadsPlan: Bool = true) async {
        guard marketplaceVisible, let market else { return }
        guard let result = try? await market.marketList(), result.report.results.first?.result != .refused else { return }
        applyMarket(result.report, reloadsPlan: reloadsPlan)
    }

    // MARK: Running one command

    /// One runner command at a time. Runs `command`, keeps its report, optionally rescans, and
    /// returns what came back (nil: ignored because something is running or the Marketplace is off).
    private func runMarket(rescanAfter outcomes: Set<MarketOutcome> = [], reloadsPlan: Bool = false,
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
        if result.report.results.first?.result != .refused { applyMarket(result.report, reloadsPlan: reloadsPlan) }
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
        var messages = results.filter { !done.contains($0.result) }.map(\.message).filter { !$0.isEmpty }
        // A plugin command that worked but says more than a confirmation (files kept for the user after
        // finishing an earlier command, a part left out) is shown as the runner wrote it, whole and per client.
        for r in results where done.contains(r.result) && !r.clients.isEmpty {
            if RunnerMessage.saysMore(r.message) { messages.append(r.message) }
            for c in r.clients where c.result != "failed" && RunnerMessage.saysMore(c.message) { messages.append(c.message) }
        }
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
        let task = Task { await runMarket(reloadsPlan: true, { try await $0.marketAdd(text) }) }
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
        switch await runMarket(reloadsPlan: true, { try await $0.marketRefresh(id) }) {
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
        switch await runMarket(reloadsPlan: true, { try await $0.marketRemove(id) }) {
        case nil: return
        case .failure(let e): showFailure(e)
        case .success(let result): noteFailures(result.report.results)
        }
    }

    // MARK: Install, update, uninstall

    /// A plugin's Install opens its card (the card is the confirmation); only skills install from here. An
    /// install can be undone (Undo uninstalls exactly what it added), so it runs at once and the button then reads
    /// Undo.
    public func install(_ ids: [String]) async {
        let (plugins, skills) = splitPlugins(ids)
        if let first = plugins.first { showCatalogDetail(first, intent: .install) }
        _ = await installOrUpdate(install: skills, update: [], accept: false)
    }

    /// A skill's Update replaces the installed copy and the app cannot go back to it, so it asks first. A plugin's
    /// Update opens its card: an update can add a hook or an MCP server, and nothing is installed without the
    /// per-client plan the user read.
    public func update(_ ids: [String]) async {
        guard marketplaceVisible, !isBusy else { return }
        let (plugins, skills) = splitPlugins(ids)
        if let first = plugins.first { showCatalogDetail(first, intent: .update) }
        guard !skills.isEmpty else { return }
        presentations.present(.marketUpdateConfirm(MarketUpdateRequest(install: [], update: skills, fromSelection: false)))
    }

    /// Yes to the Update confirmation: the updates (and the installs ticked with them).
    func runUpdate(_ r: MarketUpdateRequest) async {
        let ran = await installOrUpdate(install: r.install, update: r.update, accept: false)
        if ran && r.fromSelection { marketSelection = []; noteLeftOutPlugins(pluginsLeftOut) }
        pluginsLeftOut = 0
    }

    /// Uninstall (a skill's catalog page) cannot be undone in the app: only Install brings it back, as the
    /// version the repository has then. It asks first.
    public func requestUninstall(_ ids: [String]) {
        guard marketplaceVisible, !isBusy, !ids.isEmpty else { return }
        presentations.present(.marketUninstallConfirm(ids))
    }

    /// Undo on an item just installed: uninstalls exactly that item, with no dialog (it only returns to the state
    /// before the install). A failure shows the runner's words; the Undo stays while the item is still installed.
    public func undoInstall(_ itemID: String) async {
        guard !isBusy, installUndo[itemID] != nil else { return }
        await uninstall([itemID])
        if catalogDetailItemID == itemID { reloadPluginPlan() }
    }

    func marketUninstallConfirmation(_ ids: [String]) -> Confirmation {
        let items = marketReport?.sources.flatMap(\.items) ?? []
        let name = items.first { $0.id == ids.first }?.name ?? ids.first.map(ActionSummarizer.displayName) ?? ""
        return Confirmation(title: Copy.format(.uninstallConfirmTitle, name), message: Copy.format(.uninstallConfirmBody, name),
                            confirmLabel: Copy.text(.catalogUninstall), cancelLabel: Copy.text(.cancel))
    }

    func marketUpdateConfirmation(_ r: MarketUpdateRequest) -> Confirmation {
        let sources = marketReport?.sources ?? []
        let title: String
        let message: String
        if r.update.count == 1, let id = r.update.first,
           let source = sources.first(where: { $0.items.contains { $0.id == id } }),
           let item = source.items.first(where: { $0.id == id }) {
            title = r.install.isEmpty ? Copy.format(.updateConfirmTitle, item.name)
                : Copy.format(.updateConfirmTitleMixed, r.install.count, 1)
            message = Copy.format(.updateConfirmBody, item.name, source.id)
        } else {
            title = r.install.isEmpty ? Copy.format(.updateConfirmTitleMany, r.update.count)
                : Copy.format(.updateConfirmTitleMixed, r.install.count, r.update.count)
            message = Copy.text(.updateConfirmBodyMany)
        }
        return Confirmation(title: title, message: message, confirmLabel: Copy.text(.catalogUpdate),
                            cancelLabel: Copy.text(.cancel), isIrreversible: false)
    }

    /// Installs a whole plugin into every AI client on this Mac (the card's Install, and Finish install).
    /// Findings ask first; "Install anyway" then runs it again accepting them.
    public func installPlugin(_ itemID: String) async {
        _ = await installOrUpdate(install: [itemID], update: [], accept: false)
    }

    public func updatePlugin(_ itemID: String) async {
        _ = await installOrUpdate(install: [], update: [itemID], accept: false)
    }

    private func splitPlugins(_ ids: [String]) -> (plugins: [String], others: [String]) {
        let plugins = Set((marketReport?.sources.flatMap(\.items) ?? []).filter { $0.kind == "plugin" }.map(\.id))
        return (ids.filter(plugins.contains), ids.filter { !plugins.contains($0) })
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
        case .success(let result):
            // The last install result is stale once the plugin is gone (unless the runner said it failed).
            for id in ids where result.report.results.filter({ $0.id == id }).allSatisfy({ $0.result == .uninstalled }) {
                pluginResults[id] = nil
            }
            noteFailures(result.report.results)
        }
    }

    /// Returns whether a command ran.
    private func installOrUpdate(install: [String], update: [String], accept: Bool) async -> Bool {
        guard !(install + update).isEmpty else { return false }
        // What each item was before: only a fresh install can be undone (one that found the item installed
        // or replaced something cannot go back to the state before it).
        let before = Dictionary((marketReport?.sources.flatMap(\.items) ?? []).map { ($0.id, $0) },
                                uniquingKeysWith: { a, _ in a })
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
            for r in results where r.result == .installed && install.contains(r.id) && before[r.id]?.state == .available {
                installUndo[r.id] = InstallUndo(itemID: r.id, name: before[r.id]?.name ?? ActionSummarizer.displayName(r.id))
            }
            for r in results where !r.clients.isEmpty {
                pluginResults[r.id] = r.clients
                pluginResultsAfterUpdate[r.id] = update.contains(r.id)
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
            // A plugin touched several clients: the catalog (installed state, clients still missing) is read again.
            if results.contains(where: { !$0.clients.isEmpty }) {
                await refreshMarketCatalog(reloadsPlan: false)
                // The open card must not keep showing the plan from before: it now reports what is installed.
                if let open = catalogDetailItemID, results.contains(where: { $0.id == open && !$0.clients.isEmpty }),
                   let market {
                    planTask?.cancel()
                    pluginPlanLoading = true
                    await loadPluginPlan(open, market)
                }
            }
            return true
        }
    }
}
