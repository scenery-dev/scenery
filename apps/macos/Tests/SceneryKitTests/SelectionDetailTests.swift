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

@MainActor
struct SelectionTests {
    private func scanned(_ folder: AppFolder, _ inventory: String = "inventory-unmanaged.json",
                         local: String = "local-manage-keep.json") async throws -> (AppModel, FakeRunnerClient) {
        let fake = try FakeRunnerClient(inventory: inventory, local: local)
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return (m, fake)
    }

    @Test func selectable_rows_have_an_action_and_are_listed() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        let ids = Set(m.selectableIDs)
        #expect(ids.contains(fetcher) && ids.contains(acme))
        #expect(!ids.contains(userOff))  // no action
        #expect(!ids.contains(github))  // only the Teams upgrade: not selectable
        #expect(!ids.contains(official))  // protected, not listed
    }

    @Test func toggle_select_all_none_and_tri_state() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        #expect(m.selectionState == .none)
        m.toggleSelection(notes)
        #expect(m.selection == [notes] && m.selectionState == .some)
        m.toggleSelection(notes)
        #expect(m.selection.isEmpty && m.selectionState == .none)
        m.toggleSelection(userOff)  // not selectable
        m.toggleSelection(official)
        #expect(m.selection.isEmpty)
        m.selectAll()
        #expect(m.selection == Set(m.selectableIDs) && m.selectionState == .all)
        m.toggleSelection(notes)
        #expect(m.selectionState == .some)
        m.selectNone()
        #expect(m.selection.isEmpty && m.selectionState == .none)
    }

    @Test func select_all_follows_the_sidebar_filter() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.sidebarSelection = .plugins
        m.selectAll()
        #expect(m.selection == [acme])
        #expect(m.selectionState == .all)
        m.sidebarSelection = .skills
        #expect(m.selection.isEmpty)  // pruned to what is listed
        m.selectAll()
        #expect(m.selection.allSatisfy { $0.hasPrefix("skill:") } && !m.selection.isEmpty)
    }

    @Test func scan_clears_and_refresh_prunes_the_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.selectAll()
        await m.scan()
        #expect(m.selection.isEmpty)
        m.toggleSelection(notes); m.toggleSelection(pdf)
        // The next scan no longer has pdf-tools: an action's rescan prunes it.
        var inv = try Fixtures.inventory("inventory-unmanaged.json")
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.filter { $0.id != pdf })
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        await m.perform(.manage, on: [fetcher])
        #expect(m.selection == [notes])
    }

    @Test func bulk_actions_list_only_what_applies_with_counts() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        #expect(m.bulkActions.isEmpty)
        m.toggleSelection(notes); m.toggleSelection(pdf); m.toggleSelection(acme); m.toggleSelection(github)
        let actions = m.bulkActions
        #expect(actions.map(\.kind) == [.manage, .disable])
        #expect(actions.map(\.count) == [2, 1])
        #expect(actions.map(\.title) == ["Manage (2)", "Disable (1)"])
    }

    @Test func bulk_disable_and_enable_send_only_applicable_ids_and_clear() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder, "inventory-disabled.json", local: "local-disable.json")
        // pdf-tools and acme are disabled by Scenery; notes is managed.
        let pdfShared = "skill:shared:pdf-tools", notesShared = "skill:shared:notes"
        m.toggleSelection(pdfShared); m.toggleSelection(acme); m.toggleSelection(notesShared); m.toggleSelection(userOff)
        // The managed skill offers Remove, not Disable, so no Disable is offered for these rows.
        #expect(m.bulkActions.map(\.kind) == [.enable, .remove])
        #expect(m.bulkActions.map(\.count) == [2, 2])
        await m.performBulk(.enable)
        #expect(Set(try #require(enabled(fake))) == [pdfShared, acme])
        #expect(m.selection.isEmpty)
        // Ticking only the managed skill offers no Disable either; Disable is for a plugin Claude Code installed.
        m.toggleSelection(notesShared)
        #expect(m.bulkActions.map(\.kind) == [.remove])
        await m.performBulk(.disable)
        #expect(!fake.calls.contains { if case .disable = $0 { return true } else { return false } })
    }

    private func enabled(_ f: FakeRunnerClient) -> [String]? {
        for case .enable(let ids) in f.calls { return ids }
        return nil
    }

    @Test func bulk_manage_of_unflagged_rows_runs_with_exactly_those_ids() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(notes); m.toggleSelection(pdf); m.toggleSelection(acme)
        await m.performBulk(.manage)
        let file = ScanStore(folder: folder).fileURL
        #expect(fake.calls.contains(.manage(file, .ids([notes, notesCopy, pdf]), [])))
        #expect(m.selection.isEmpty)
    }

    @Test func bulk_manage_of_flagged_rows_runs_without_asking() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(fetcher); m.toggleSelection(notes)
        await m.performBulk(.manage)
        #expect(m.presentations.current == nil)
        let file = ScanStore(folder: folder).fileURL
        #expect(fake.calls.contains(.manage(file, .ids([fetcher, notes, notesCopy]), [])))
        #expect(m.selection.isEmpty)
    }

    @Test func bulk_remove_goes_through_the_confirmation() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder, "inventory-managed.json", local: "local-remove.json")
        m.toggleSelection("skill:shared:notes"); m.toggleSelection("skill:shared:pdf-tools"); m.toggleSelection(acme)
        #expect(m.bulkActions.map(\.kind) == [.disable, .remove])
        await m.performBulk(.remove)
        #expect(m.pendingRemove == ["skill:shared:notes", "skill:shared:pdf-tools"])
        #expect(!fake.calls.contains { if case .remove = $0 { return true } else { return false } })
        await m.confirmPendingRemove()
        #expect(fake.calls.contains(.remove(["skill:shared:notes", "skill:shared:pdf-tools"])))
        #expect(m.selection.isEmpty)
    }

    @Test func cancelling_a_bulk_remove_keeps_the_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder, "inventory-managed.json", local: "local-remove.json")
        m.toggleSelection("skill:shared:notes")
        await m.performBulk(.remove)
        m.cancelRemove()
        #expect(m.selection == ["skill:shared:notes"])
    }

    @Test func manage_all_ignores_the_selection_and_the_filter() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.sidebarSelection = .plugins
        m.toggleSelection(acme)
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
        #expect(d.name == "fetcher" && d.kindLabel == "skill")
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
        #expect(d.stateControl == .manage)
        #expect(d.moreActions == [.details])
    }

    @Test func detail_of_a_no_findings_skill() throws {
        let item = try #require(try Fixtures.inventory("inventory-managed.json").items.first { $0.id == "skill:shared:notes" })
        let d = DetailPresenter.make(item, managementAllowed: true)
        #expect(d.verdict == .none && d.findings.isEmpty && d.notFullyCheckedNote == nil)
        #expect(!d.failing && d.nextSteps.isEmpty)
        #expect(d.stateText == "managed · all clients")
        #expect(d.stateControl == .remove)
        #expect(d.moreActions == [.details, .shareWithTeam])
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
        let listed = ResultsSections.rows(inv, category: .all, managementAllowed: true).map(\.id)
        #expect(!listed.contains(official))
        #expect(listed.count == inv.items.count - 2)  // one protected, two copies of notes in one row
        let counts = ResultsSections.displayCounts(inv)
        #expect(counts.plugins == 2 && counts.skills == 3 && counts.mcpServers == 1)
        #expect(ResultsSections.counts(inv).plugins == 3)
        let side = ResultsSections.categoryCounts(inv)
        #expect(side[.all] == inv.items.count - 2 && side[.plugins] == 2)
        #expect(ResultsSections.rows(inv, category: .plugins, managementAllowed: true).map(\.id)
            == [acme, userOff])
    }

    @Test func the_report_and_lead_totals_leave_protected_items_out() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        let html = ReportBuilder.html(inventory: inv, generatedAt: Date(timeIntervalSince1970: 0), machineName: nil)
        #expect(!html.contains("claude-plugins-official"))
        #expect(!html.contains("~/.claude/plugins/cache/claude-plugins-official"))
        #expect(html.contains(ResultsModel.countsLine(ResultsSections.displayCounts(inv))))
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
        #expect(try row(u, notes).stateControl == .manage)
        #expect(try row(u, notes).moreActions == [.details])
        let managed = try row("inventory-managed.json", "skill:shared:notes")
        #expect(managed.stateControl == .remove && managed.moreActions == [.details, .shareWithTeam])
        let off = try row("inventory-disabled.json", "skill:shared:pdf-tools")
        #expect(off.stateControl == .enable && off.moreActions == [.details, .remove])
        #expect(try row(u, acme).stateControl == .disable && row(u, acme).moreActions == [.details])
        #expect(try row("inventory-disabled.json", acme).stateControl == .enable)
        #expect(try row(u, userOff).stateControl == .label("disabled in Claude Code", .gray))
        #expect(try row(u, userOff).moreActions == [.details])
        #expect(try row(u, github).stateControl == .label("Teams feature", .blue))
        #expect(try row(u, github).actions == [.teamsFeature])
        #expect(try row(u, official).stateControl == .label("built in · left alone", .gray))
    }

    @Test func no_actions_for_an_old_daemon_or_a_full_runner() throws {
        let old = try row("inventory-managed.json", "skill:shared:notes", actions: false)
        #expect(old.actions.isEmpty && old.moreActions == [.details])
        #expect(old.stateControl == .label("managed · all clients", .blue))
        let full = try row("inventory-unmanaged.json", notes, allowed: false)
        #expect(full.actions.isEmpty && full.stateControl == .label("", .gray))
        // Enable survives under a full runner.
        #expect(try row("inventory-disabled.json", "skill:shared:pdf-tools", allowed: false).stateControl == .enable)
    }

    @Test func verdict_for_every_check_tone_and_never_green() throws {
        #expect(CheckVerdict(.neutral) == .none)
        #expect(CheckVerdict(.warning) == .fail(.warning))
        #expect(CheckVerdict(.critical) == .fail(.critical))
        #expect(CheckVerdict(.muted) == .notChecked)
        #expect(ChipTone(for: CheckVerdict.fail(.critical)) == .red)
        #expect(ChipTone(for: CheckVerdict.fail(.warning)) == .orange)
        #expect(ChipTone(for: CheckVerdict.none) == .gray && ChipTone(for: CheckVerdict.notChecked) == .gray)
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
            && key != .chooseCopyTitle && key != .duplicateFixPair {
            // "Choose the one to keep" stays (conflictTitle); the Teams hold line "Choose the copy to keep."
            // (holdFixChoose) and the button "Choose a copy" (chooseCopy) and the sheet title "Choose the copy of %@ to keep" (chooseCopyTitle) are the exact texts the brief requires, and "Choose" there is not the old
            // "Select..." menu label this test guards against.
            let t = Copy.text(key)
            for banned in ["Turn off", "Turn on", "Scan again", "Scan Again", "Choose", "Select..."] {
                #expect(!t.contains(banned), "\(key): \(t)")
            }
        }
        #expect(Copy.text(.disable) == "Disable" && Copy.text(.enable) == "Enable")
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
        m.toggleSelection(pdf)
        await m.perform(.manage, on: [fetcher])
        #expect(m.presentations.current == nil)
        let file = ScanStore(folder: folder).fileURL
        #expect(manageCalls(fake) == [.manage(file, .ids([fetcher]), [])])
        #expect(m.selection == [pdf])
    }

    @Test func a_failed_or_thrown_bulk_action_keeps_the_ticks() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(notes); m.toggleSelection(pdf)
        fake.localResult = .failure(.helperMissing)
        await m.performBulk(.manage)
        #expect(m.selection == [notes, pdf])
        // A flagged row too: the runner throws, ticks stay.
        m.toggleSelection(fetcher)
        await m.performBulk(.manage)
        #expect(m.selection == [notes, pdf, fetcher])
        // The next scan's rescan drops a vanished row from the ticks.
        var inv = try Fixtures.inventory("inventory-unmanaged.json")
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.filter { $0.id != pdf })
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        await m.performBulk(.manage)
        #expect(m.selection == [notes, fetcher])
    }

    @Test func a_thrown_bulk_disable_keeps_the_ticks() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder, local: "local-disable.json", inventory: "inventory-managed.json")
        let notesShared = "skill:shared:notes"
        m.toggleSelection(notesShared)
        fake.localResult = .failure(.helperMissing)
        await m.performBulk(.disable)
        #expect(m.selection == [notesShared])
    }

    @Test func a_dismissed_remove_confirm_is_not_remembered_as_bulk() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder, local: "local-remove.json", inventory: "inventory-managed.json")
        m.toggleSelection("skill:shared:notes"); m.toggleSelection(acme)
        await m.performBulk(.remove)
        let id = try #require(m.presentations.current?.id)
        m.presentations.didDismiss(id)
        #expect(m.pendingRemove == nil)
        let ticked = m.selection
        m.requestRemove([acme])  // a single remove from a row
        await m.confirmPendingRemove()
        #expect(m.selection == ticked)  // not treated as the dismissed bulk remove
    }

    @Test func bulk_manage_with_a_conflict_opens_the_conflict_sheet() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder, local: "local-manage-conflict.json")
        m.toggleSelection(notes)
        await m.performBulk(.manage)
        let group = try #require(m.pendingConflict)
        #expect(group.candidates == ["skill:claude-code:notes", "skill:shared:notes"])
    }

    @Test func the_bulk_bar_has_nothing_to_show_without_bulk_actions() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder, local: "local-manage-refused.json")
        m.toggleSelection(notes)
        await m.performBulk(.manage)  // the full-runner refusal turns management off
        #expect(m.selection.isEmpty || m.bulkActions.isEmpty)
        #expect(m.selection.isSubset(of: Set(m.selectableIDs)))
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
