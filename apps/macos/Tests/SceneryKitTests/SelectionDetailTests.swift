import Foundation
import Testing
@testable import SceneryKit

private let fetcher = "skill:claude-code:fetcher"
private let notes = "skill:claude-code:notes"
/// The same skill in the shared folder: the table shows both as one row.
private let notesCopy = "skill:shared:notes"
private let pdf = "skill:claude-code:pdf-tools"
private let acme = "plugin:claude-code:acme-toolkit@acme"
private let userOff = "plugin:claude-code:user-off@acme"
private let github = "mcp:claude-code:github"
private let official = "plugin:claude-code:github@claude-plugins-official"

private let fetcherShared = "skill:shared:fetcher"
private let notesShared = "skill:shared:notes"
private let pdfShared = "skill:shared:pdf-tools"

/// Table selection: any listed row can be selected; Remove (Delete key, menus) acts on the removable ones.
@MainActor
struct SelectionTests {
    private func scanned(_ folder: AppFolder, _ inventory: String = "inventory-managed.json",
                         local: String = "local-remove.json") async throws -> (AppModel, FakeRunnerClient) {
        let fake = try FakeRunnerClient(inventory: inventory, local: local)
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return (m, fake)
    }

    @Test func every_listed_row_is_selectable_and_removable_ones_offer_remove() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        let listed = Set(m.listedRowIDs)
        #expect(listed.contains(fetcherShared) && listed.contains(notesShared) && listed.contains(github))
        #expect(!listed.contains(official))  // protected, not listed
        let removable = Set(m.visibleRows.filter { $0.actions.contains(.remove) }.map(\.id))
        #expect(removable.contains(acme))  // Claude Code installed it: free mode removes it to the Archive
        #expect(!removable.contains(github))
    }

    @Test func select_all_rows_follows_the_sidebar_filter_and_action_needed_lists_what_waits() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.sidebarSelection = .skills
        m.selectAllRows()
        #expect(m.selection.allSatisfy { $0.hasPrefix("skill:") } && !m.selection.isEmpty)
        m.sidebarSelection = .plugins
        #expect(m.selection.isEmpty)  // pruned to what is listed
        m.sidebarSelection = .needsYou
        m.selectAllRows()
        // Action needed is a table too: Select All takes the tools that wait, and only those.
        #expect(Set(m.listedRowIDs) == Set(m.actionNeededRows.map(\.id)) && Set(m.selection) == Set(m.listedRowIDs))
    }

    @Test func scan_clears_and_refresh_prunes_the_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.selectAllRows()
        await m.scan()
        #expect(m.selection.isEmpty)
        m.selection = [notesShared, pdfShared]
        // The next scan no longer has pdf-tools: an action's rescan prunes it.
        var inv = try Fixtures.inventory("inventory-managed.json")
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.filter { $0.id != pdfShared })
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        await m.perform(.remove, on: [fetcherShared])
        #expect(m.selection == [notesShared])
    }

    @Test func the_menu_for_a_selection_counts_what_can_be_removed() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        #expect(m.menuEntries(for: []).isEmpty)
        let entries = m.menuEntries(for: [notesShared, pdfShared, acme, github])
        // All three go to the Archive (the Claude Code plugin too), so it runs at once: no ellipsis.
        #expect(entries.last?.title == "Remove 3 tools")
    }

    @Test func a_remove_that_can_be_undone_runs_at_once() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.selection = [notesShared, pdfShared, acme]
        #expect(await m.removeSelected())
        #expect(m.pendingRemove == nil)
        let removed = fake.calls.compactMap { call -> Set<String>? in
            if case .remove(let ids) = call { return Set(ids) } else { return nil }
        }
        #expect(removed == [[notesShared, pdfShared, acme]])
        #expect(m.selection.isEmpty)
    }

    @Test func delete_on_rows_that_cannot_be_removed_does_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.selection = [github]
        #expect(await m.removeSelected() == false)
        #expect(!fake.calls.contains { if case .remove = $0 { return true } else { return false } })
        #expect(m.selection == [github])
    }

    @Test func delete_while_busy_reports_false_so_the_table_beeps() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.selection = [notesShared]
        m.isBusy = true
        #expect(await m.removeSelected() == false)
        #expect(!fake.calls.contains { if case .remove = $0 { return true } else { return false } })
    }

    @Test func tool_menu_remove_follows_the_row_menu() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.selection = [github]  // cannot be removed: the menu's Remove is disabled
        #expect(m.toolMenuEnabled && !m.toolRemoveEnabled)
        m.selection = [notesShared]
        #expect(m.toolRemoveEnabled)
    }

    @Test func remove_goes_through_the_confirmation_when_it_cannot_be_undone() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        fake.fromMarketplace([notesShared])  // a Marketplace skill: the Remove cannot be undone
        await m.scan()
        m.selection = [notesShared, pdfShared, acme]
        #expect(m.menuEntries(for: [notesShared, pdfShared, acme]).last?.title == "Remove 3 tools…")
        await m.removeSelected()
        #expect(Set(m.pendingRemove ?? []) == [notesShared, pdfShared, acme])
        #expect(!fake.calls.contains { if case .remove = $0 { return true } else { return false } })
        await m.confirmPendingRemove()
        let removed = fake.calls.compactMap { call -> Set<String>? in
            if case .remove(let ids) = call { return Set(ids) } else { return nil }
        }
        #expect(removed == [[notesShared, pdfShared, acme]])
        #expect(m.selection.isEmpty)
    }

    @Test func a_thrown_remove_keeps_the_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.selection = [notesShared]
        fake.localResult = .failure(.helperMissing)
        await m.removeSelected()
        await m.confirmPendingRemove()
        #expect(m.selection == [notesShared])
    }

    @Test func cancelling_a_remove_keeps_the_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        fake.fromMarketplace([notesShared])
        await m.scan()
        m.selection = [notesShared]
        await m.removeSelected()
        m.cancelRemove()
        #expect(m.selection == [notesShared])
    }

    @Test func manage_all_ignores_the_selection_and_the_filter() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder, "inventory-unmanaged.json", local: "local-manage-keep.json")
        m.sidebarSelection = .plugins
        await m.manageAll()
        let file = ScanStore(folder: folder).fileURL
        let all = ResultsSections.rows(try #require(m.saved).snapshot.inventory, managementAllowed: true).filter { $0.actions.contains(.manage) }.flatMap(\.ids)
        #expect(all.count > 1)
        #expect(fake.calls.contains(.manage(file, .ids(all), [])))
    }
}

@MainActor
struct DetailAndHiddenTests {
    private func scanned(_ folder: AppFolder, _ inventory: String = "inventory-unmanaged.json") async throws -> (AppModel, FakeRunnerClient) {
        let fake = try FakeRunnerClient(inventory: inventory)
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return (m, fake)
    }

    @Test func back_is_available_only_on_a_detail_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        #expect(!m.canGoBack && !m.canGoBackFromMenu)
        m.showDetail(fetcher)
        #expect(m.canGoBack && m.canGoBackFromMenu && m.detailPageShowing)
        m.closeDetail()
        #expect(!m.canGoBack)
    }

    @Test func detail_of_an_mcp_server_shows_the_file_only() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.showDetail(github)
        let d = try #require(m.detail)
        #expect(d.installedIn.map(\.path) == ["~/.claude.json"])
    }

    @Test func detail_of_a_flagged_skill() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.showDetail(fetcher)
        let d = try #require(m.detail)
        #expect(d.name == "fetcher" && d.kindLabel == "Skill")
        #expect(d.installedIn == [InstalledCopy(id: fetcher, clientLabel: "Claude Code", path: "~/.claude/skills/fetcher")])
        #expect(d.verdict == .fail(.critical) && d.failing)
        let f = try #require(d.findings.first)
        #expect(d.findings.count == 1 && d.findingGroups.first?.clientLabel == nil)
        #expect(f.ruleId == "skill.download_and_execute" && f.severityLabel == "critical" && f.location == "SKILL.md:5")
        #expect(f.message == "downloads content and pipes it to a shell or interpreter")
        #expect(f.what == "Downloads content and pipes it to a shell or interpreter.")
        #expect(f.reason == "Rule skill.download_and_execute matched at SKILL.md:5.")
        #expect(f.remediation.hasPrefix("Remove the command that downloads and runs a script"))
        #expect(d.nextSteps == Copy.text(.detailNextSteps))
        #expect(d.notFullyCheckedNote == nil)
        #expect(d.scopeNote == Copy.text(.basicCheckScope))
        #expect(d.moreActions == [.details, .manage])
    }

    @Test func detail_of_a_no_findings_skill() throws {
        let item = try #require(try Fixtures.inventory("inventory-managed.json").items.first { $0.id == "skill:shared:notes" })
        let d = DetailPresenter.make(item, managementAllowed: true)
        #expect(d.verdict == .none && d.findings.isEmpty && d.notFullyCheckedNote == nil)
        #expect(!d.failing && d.nextSteps.isEmpty)
        #expect(d.stateWords == Copy.text(.detailStateOn))
        #expect(d.moreActions == [.details, .remove, .shareWithTeam])
    }

    @Test func detail_of_not_checked_and_incomplete_items() throws {
        let item = try #require(try Fixtures.inventory("inventory-unmanaged.json").items.first { $0.id == official })
        let d = DetailPresenter.make(item, managementAllowed: true)
        #expect(d.verdict == .notChecked && d.findings.isEmpty)
        #expect(d.notFullyCheckedNote == Copy.text(.detailNotChecked))
        let skipped = CheckResult(rulesetVersion: "1", status: .incomplete, worst: nil, findings: [], filesChecked: 3, filesSkipped: 2)
        let base = makeItem(status: .incomplete)
        let inc = InventoryItem(id: base.id, kind: base.kind, client: base.client, name: base.name, path: base.path,
                                contentHash: nil, state: .unmanaged, enabled: nil, marketplace: nil,
                                protected: false, paidOnly: false, check: skipped)
        let di = DetailPresenter.make(inc, managementAllowed: true)
        #expect(di.verdict == .notChecked)
        #expect(di.notFullyCheckedNote == "Not fully checked: 2 of 5 files were skipped.")
    }

    @Test func detail_opens_closes_and_clears_when_the_item_disappears() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.showDetail(official)  // protected: not listed
        #expect(m.detailItemID == nil)
        m.showDetail("skill:nope")
        #expect(m.detailItemID == nil)
        m.showDetail(notes)
        #expect(m.detailItemID == notes && m.detail != nil)
        #expect(m.canScanAgain)  // a page, not a sheet
        m.closeDetail()
        #expect(m.detailItemID == nil && m.detail == nil)
        m.showDetail(notes)
        var inv = try Fixtures.inventory("inventory-unmanaged.json")
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.filter { $0.name != "notes" })
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        await m.scan()
        #expect(m.detailItemID == nil)
    }

    @Test func details_action_opens_the_page() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        await m.perform(.details, on: [notes])
        #expect(m.detailItemID == notes)
    }

    @Test func protected_items_are_hidden_from_sections_and_counts() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        // Under a runner the app cannot manage with (nothing hidden as "not added yet").
        let listed = ResultsSections.rows(inv, category: .all, managementAllowed: false).map(\.id)
        #expect(!listed.contains(official) && listed.contains(userOff))  // protected; off in Claude Code is listed
        #expect(listed.count == inv.items.count - 2)  // the protected one, and two copies of notes in one row
        let counts = ResultsSections.displayCounts(inv)
        #expect(counts.plugins == 2 && counts.skills == 3 && counts.mcpServers == 1)
        #expect(ResultsSections.counts(inv).plugins == 3)
        let side = ResultsSections.categoryCounts(inv)
        #expect(side[.all] == inv.items.count - 2 && side[.plugins] == 2)
        #expect(ResultsSections.rows(inv, category: .plugins, managementAllowed: true).map(\.id) == [acme, userOff])
        // Free mode lists the skills not added yet too.
        #expect(ResultsSections.rows(inv, category: .skills, managementAllowed: true).count == 3)
        #expect(ResultsSections.categoryCounts(inv, managementAllowed: true)[.skills] == 3)
    }

    @Test func the_report_and_lead_totals_leave_protected_items_out() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        let html = ReportBuilder.html(inventory: inv, generatedAt: Date(timeIntervalSince1970: 0), machineName: nil)
        #expect(!html.contains("claude-plugins-official"))
        #expect(!html.contains("~/.claude/plugins/cache/claude-plugins-official"))
        // The report lists every tool found (a plugin off in Claude Code too); only protected items are left out.
        #expect(html.contains(ResultsModel.countsLine(ResultsSections.counts(ResultsSections.visible(inv)))))
    }

    @Test func the_lead_summary_uses_the_listed_totals() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        var form = LeadForm(demoRequested: false)
        form.name = "A"; form.email = "a@example.com"
        let sent = FakeLeads()
        let model = AppModel(runner: try FakeRunnerClient(), scans: ScanStore(folder: folder),
                             appState: AppStateStore(folder: folder), leads: sent, pendingLeads: PendingLeadStore(folder: folder), presentations: steadyCoordinator())
        await model.start()
        await model.scan()
        await model.submitLead(form, thenSaveReport: false)
        let summary = try #require(sent.sent.first?.scanSummary)
        #expect(summary == ScanSummary(ResultsSections.displayCounts(try #require(m.saved).snapshot.inventory)))
    }
}

struct StateControlTests {
    private func row(_ file: String, _ id: String, allowed: Bool = true, actions: Bool = true) throws -> RowPresentation {
        let item = try #require(try Fixtures.inventory(file).items.first { $0.id == id })
        return RowPresenter.make(item, managementAllowed: allowed, actionsAllowed: actions)
    }

    @Test func every_row_kind() throws {
        let u = "inventory-unmanaged.json"
        #expect(try row(u, notes).actions.first == .manage)
        #expect(try row(u, notes).moreActions == [.details, .manage])
        let managed = try row("inventory-managed.json", "skill:shared:notes")
        let off = try row("inventory-disabled.json", "skill:shared:pdf-tools")
        #expect(try row(u, acme).actions == [.remove] && row(u, acme).moreActions == [.details, .remove])
        #expect(try row(u, acme, allowed: false).actions.isEmpty)
        #expect(try row("inventory-disabled.json", acme).actions == [.turnOn, .remove])
        #expect(try row(u, userOff).stateText == "Off in Claude Code")
        #expect(try row(u, userOff).moreActions == [.details, .remove])
        #expect(try row(u, github).stateText == "Teams feature")
        #expect(try row(u, github).actions == [.teamsFeature])
        #expect(try row(u, official).stateText == "built in · left alone")
    }

    @Test func no_actions_for_an_old_daemon_or_a_full_runner() throws {
        let old = try row("inventory-managed.json", "skill:shared:notes", actions: false)
        #expect(old.actions.isEmpty && old.moreActions == [.details])
        let full = try row("inventory-unmanaged.json", notes, allowed: false)
        #expect(full.actions.isEmpty && full.stateText.isEmpty)
        // Enable survives under a full runner.
        #expect(try row("inventory-disabled.json", "skill:shared:pdf-tools", allowed: false).actions == [.turnOn])
    }

    @Test func verdict_for_every_check_tone_and_never_green() throws {
        #expect(CheckVerdict(.neutral) == .none)
        #expect(CheckVerdict(.warning) == .fail(.warning))
        #expect(CheckVerdict(.critical) == .fail(.critical))
        #expect(CheckVerdict(.muted) == .notChecked)
        #expect(ChipTone(for: CheckVerdict.fail(.critical)) == .critical)
        #expect(ChipTone(for: CheckVerdict.fail(.warning)) == .warning)
        #expect(ChipTone(for: CheckVerdict.none) == .info && ChipTone(for: CheckVerdict.notChecked) == .info)
        let f = [makeFinding("x", severity: .high)]
        let cases: [(CheckStatus, [Finding], CheckVerdict)] = [
            (.noKnownIndicators, [], .none), (.findings, f, .fail(.warning)),
            (.findings, [makeFinding("x")], .fail(.critical)), (.incomplete, [], .notChecked),
            (.incomplete, f, .fail(.warning)), (.notChecked, [], .notChecked), (.unknown, [], .notChecked),
        ]
        for (status, findings, expected) in cases {
            let r = RowPresenter.make(makeItem(status: status, findings: findings), managementAllowed: true)
            #expect(r.verdict == expected, "\(status)")
        }
    }

    @Test func copy_has_no_old_labels() {
        for key in CopyKey.allCases where key != .conflictTitle && key != .holdFixChoose && key != .chooseCopy
            && key != .chooseCopyTitle && key != .duplicateFixPair && key != .actionChooseCopy && key != .actionWhyCopyDiffers {
            // "Choose the one to keep" stays (conflictTitle); the Teams hold line "Choose the copy to keep."
            // (holdFixChoose) and the button "Choose a copy" (chooseCopy) and the sheet title "Choose the copy of %@ to keep" (chooseCopyTitle) are the exact texts the brief requires, and "Choose" there is not the old
            // "Select..." menu label this test guards against.
            let t = Copy.text(key)
            for banned in ["Scan again", "Scan Again", "Choose", "Select..."] {
                #expect(!t.contains(banned), "\(key): \(t)")
            }
        }
        #expect(Copy.text(.enable) == "Turn on" && Copy.text(.manage) == "Add to Scenery")
        // No "Enable", "Disable", "Disabled" or "Manage" on the tool actions, marks or Action needed.
        let banned = try! NSRegularExpression(pattern: #"\b(Enable|Disable|Disabled|Manage)\b"#)
        let toolKeys: [CopyKey] = [.manage, .enable, .remove, .details, .actionChooseCopy, .actionCompare,
                                   .markOnline, .markLocal, .markSyncing, .markWarning, .markCritical, .markTeamsFeature,
                                   .detailStateOn, .detailStateTurnedOffEarlier, .actionReviewFinding,
                                   .stateOff, .syncChipDisabled]
        for key in toolKeys {
            let t = Copy.text(key)
            #expect(banned.firstMatch(in: t, range: NSRange(t.startIndex..., in: t)) == nil, "\(key): \(t)")
        }
        #expect(Copy.text(.refresh) == "Refresh" && Copy.text(.menuRefresh) == "Refresh")
    }
}

/// Blocks `manage` until opened, so a test can look at the model while it is busy.
private final class GatedRunner: RunnerClient, @unchecked Sendable {
    let inner: FakeRunnerClient
    private let lock = NSLock()
    private var open = false
    init(_ inner: FakeRunnerClient) { self.inner = inner }
    func release() { lock.lock(); open = true; lock.unlock() }
    private var isOpen: Bool { lock.lock(); defer { lock.unlock() }; return open }
    func inventory() async throws -> InventorySnapshot { try await inner.inventory() }
    func manage(from f: URL, selection: ManageSelection, keep: [String]) async throws -> LocalCommandResult {
        while !isOpen { try? await Task.sleep(nanoseconds: 2_000_000) }
        return try await inner.manage(from: f, selection: selection, keep: keep)
    }
    func disable(_ ids: [String]) async throws -> LocalCommandResult { try await inner.disable(ids) }
    func enable(_ ids: [String]) async throws -> LocalCommandResult { try await inner.enable(ids) }
    func remove(_ ids: [String]) async throws -> LocalCommandResult { try await inner.remove(ids) }
    func restore() async throws -> LocalCommandResult { try await inner.restore() }
}

@MainActor
struct ReviewFixWaveTests {
    private func scanned(_ folder: AppFolder, local: String = "local-manage-keep.json",
                         inventory: String = "inventory-unmanaged.json") async throws -> (AppModel, FakeRunnerClient) {
        let fake = try FakeRunnerClient(inventory: inventory, local: local)
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return (m, fake)
    }

    private func manageCalls(_ f: FakeRunnerClient) -> [FakeRunnerClient.Call] {
        f.calls.filter { if case .manage = $0 { return true } else { return false } }
    }

    @Test func picking_a_sidebar_category_returns_to_the_table() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.showDetail(notes)
        #expect(m.detailItemID == notes)
        m.sidebarSelection = .skills
        #expect(m.detailItemID == nil && m.detail == nil)
    }

    @Test func single_flagged_manage_runs_with_exactly_that_id_and_keeps_other_ticks() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        await m.perform(.manage, on: [fetcher])
        #expect(m.presentations.current == nil)
        let file = ScanStore(folder: folder).fileURL
        #expect(manageCalls(fake) == [.manage(file, .ids([fetcher]), [])])
    }

    @Test func a_dismissed_remove_confirm_is_not_remembered_as_bulk() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder, local: "local-remove.json", inventory: "inventory-managed.json")
        fake.fromMarketplace(["skill:shared:notes"])  // the bulk Remove cannot be undone, so it asks
        await m.scan()
        m.selection = ["skill:shared:notes", acme]
        await m.removeSelected()
        let id = try #require(m.presentations.current?.id)
        m.presentations.didDismiss(id)
        #expect(m.pendingRemove == nil)
        let ticked = m.selection
        await m.requestRemove([acme])  // a single remove from a row
        await m.confirmPendingRemove()
        #expect(m.selection == ticked)  // not treated as the dismissed bulk remove
    }

    @Test func choose_a_copy_with_a_conflict_opens_the_conflict_sheet() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder, local: "local-manage-conflict.json")
        // Action needed's Choose a copy runs the same manage, which opens the sheet.
        let row = try #require(m.actionNeededRows.first { $0.name == "notes" })
        await m.performActionNeeded(row)
        let group = try #require(m.pendingConflict)
        #expect(group.candidates == ["skill:claude-code:notes", "skill:shared:notes"])
    }

    @Test func a_refused_manage_leaves_a_selection_of_listed_rows() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder, local: "local-manage-refused.json")
        await m.perform(.manage, on: [notes])  // the full-runner refusal turns management off
        #expect(m.selection.isSubset(of: Set(m.listedRowIDs)))
    }

    @Test func any_finding_is_a_fail_whatever_the_status() {
        let high = [makeFinding("x", severity: .high)]
        let crit = [makeFinding("x"), makeFinding("y", severity: .high)]
        let cases: [(CheckStatus, [Finding], CheckVerdict)] = [
            (.noKnownIndicators, high, .fail(.warning)), (.notChecked, crit, .fail(.critical)),
            (.unknown, high, .fail(.warning)), (.incomplete, crit, .fail(.critical)),
        ]
        for (status, findings, expected) in cases {
            let r = RowPresenter.make(makeItem(status: status, findings: findings), managementAllowed: true)
            #expect(r.verdict == expected && r.flagged, "\(status)")
        }
    }

    @Test func the_warning_icon_has_words_for_assistive_technology() {
        #expect(Copy.text(.failedCheckLabel) == "Failed the basic check")
        #expect(Copy.text(.failedCheckHelp).hasPrefix("Failed the basic check"))
    }

    @Test func opening_a_detail_page_works_while_busy() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fake = try FakeRunnerClient()
        let gate = GatedRunner(fake)
        let m = AppModel(runner: gate, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        let busy = Task { await m.manage(ids: [notes]) }
        while !m.isBusy { await Task.yield() }
        m.showDetail(pdf)
        #expect(m.detailItemID == pdf)
        m.closeDetail()
        await m.perform(.details, on: [notes])
        #expect(m.detailItemID == notes)
        gate.release()
        await busy.value
    }
}
