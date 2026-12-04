import Foundation
import Testing
@testable import SceneryKit

private let fetcher = "skill:claude-code:fetcher"
private let notes = "skill:claude-code:notes"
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
        await m.confirmFlaggedManage()  // flagged: asks first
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
        #expect(m.bulkActions.map(\.kind) == [.disable, .enable, .remove])
        #expect(m.bulkActions.map(\.count) == [1, 2, 2])
        await m.performBulk(.enable)
        #expect(Set(try #require(enabled(fake))) == [pdfShared, acme])
        #expect(m.selection.isEmpty)
        m.toggleSelection(notesShared)
        await m.performBulk(.disable)
        #expect(fake.calls.contains(.disable([notesShared])))
        #expect(m.lastSummary != nil)
        #expect(m.selection.isEmpty)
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
        #expect(fake.calls.contains(.manage(file, .ids([notes, pdf]), [])))
        #expect(m.selection.isEmpty)
    }

    @Test func bulk_manage_of_flagged_rows_asks_first_for_the_selected_ids_only() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(fetcher); m.toggleSelection(notes)
        await m.performBulk(.manage)
        #expect(m.confirmFlagged?.map(\.id) == [fetcher])
        #expect(m.pendingManageIDs == [fetcher, notes])
        #expect(m.flaggedConfirmButtonTitle == "Manage")
        #expect(!fake.calls.contains { if case .manage = $0 { return true } else { return false } })
        await m.confirmFlaggedManage()
        let file = ScanStore(folder: folder).fileURL
        #expect(fake.calls.contains(.manage(file, .ids([fetcher, notes]), [])))
        #expect(m.selection.isEmpty && m.pendingManageIDs == nil)
    }

    @Test func cancelling_the_flagged_confirm_keeps_the_selection() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.toggleSelection(fetcher)
        await m.performBulk(.manage)
        m.cancelFlagged()
        #expect(m.pendingManageIDs == nil && m.selection == [fetcher])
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
        let all = ResultsSections.make(try #require(m.saved).snapshot.inventory, managementAllowed: true)
            .flatMap(\.rows).filter { $0.actions.contains(.manage) }.map(\.id)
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

    @Test func detail_of_a_flagged_skill() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await scanned(folder)
        m.showDetail(fetcher)
        let d = try #require(m.detail)
        #expect(d.name == "fetcher" && d.kindLabel == "skill" && d.clientLabel == "Claude Code")
        #expect(d.path == "~/.claude/skills/fetcher")
        #expect(d.verdict == .fail(.critical))
        #expect(d.checkText == "⚑ critical: downloads content and pipes it to a shell or interpreter")
        #expect(d.findings == [DetailFinding(
            ruleId: "skill.download_and_execute", severity: .critical, severityLabel: "critical",
            message: "downloads content and pipes it to a shell or interpreter", location: "SKILL.md:5")])
        #expect(d.notFullyCheckedNote == nil)
        #expect(d.scopeNote == Copy.text(.basicCheckScope))
        #expect(d.stateControl == .manage)
        #expect(d.moreActions == [.details])
    }

    @Test func detail_of_a_no_findings_skill() throws {
        let item = try #require(try Fixtures.inventory("inventory-managed.json").items.first { $0.id == "skill:shared:notes" })
        let d = DetailPresenter.make(item, managementAllowed: true)
        #expect(d.verdict == .none && d.findings.isEmpty && d.notFullyCheckedNote == nil)
        #expect(d.checkText == "Basic check: no known indicators")
        #expect(d.stateText == "managed · all clients")
        #expect(d.stateControl == .disable)
        #expect(d.moreActions == [.details, .shareWithTeam, .remove])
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
                        items: inv.items.filter { $0.id != notes })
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
        let listed = ResultsSections.make(inv, category: .all, managementAllowed: true).flatMap(\.rows).map(\.id)
        #expect(!listed.contains(official))
        #expect(listed.count == inv.items.count - 1)
        let counts = ResultsSections.displayCounts(inv)
        #expect(counts.plugins == 2 && counts.skills == 4 && counts.mcpServers == 1)
        #expect(ResultsSections.counts(inv).plugins == 3)
        let side = ResultsSections.categoryCounts(inv)
        #expect(side[.all] == inv.items.count - 1 && side[.plugins] == 2)
        #expect(ResultsSections.make(inv, category: .plugins, managementAllowed: true).flatMap(\.rows).map(\.id)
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
        #expect(managed.stateControl == .disable && managed.moreActions == [.details, .shareWithTeam, .remove])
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
        #expect(CheckVerdict.none.label == "" && CheckVerdict.notChecked.label == "Not checked")
        #expect(CheckVerdict.fail(.critical).label == "Fail" && CheckVerdict.fail(.warning).label == "Fail")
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
        for key in CopyKey.allCases where key != .conflictTitle {  // "Choose the one to keep" stays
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

    @Test func single_flagged_manage_asks_first_with_exactly_that_id() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        await m.perform(.manage, on: [fetcher])
        #expect(m.confirmFlagged?.map(\.id) == [fetcher])
        #expect(m.pendingManageIDs == [fetcher])
        #expect(m.flaggedConfirmButtonTitle == "Manage")
        #expect(manageCalls(fake).isEmpty)
        m.cancelFlagged()
        #expect(manageCalls(fake).isEmpty && m.pendingManageIDs == nil)
        await m.perform(.manage, on: [fetcher])
        await m.confirmFlaggedManage()
        let file = ScanStore(folder: folder).fileURL
        #expect(manageCalls(fake) == [.manage(file, .ids([fetcher]), [])])
    }

    @Test func single_flagged_manage_keeps_other_ticks_and_unflagged_manage_is_immediate() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(pdf)
        await m.perform(.manage, on: [fetcher])
        await m.confirmFlaggedManage()
        #expect(m.selection == [pdf])
        await m.perform(.manage, on: [notes])
        #expect(m.confirmFlagged == nil)
        let file = ScanStore(folder: folder).fileURL
        #expect(manageCalls(fake).last == .manage(file, .ids([notes]), []))
    }

    @Test func a_failed_or_thrown_bulk_action_keeps_the_ticks() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(notes); m.toggleSelection(pdf)
        fake.localResult = .failure(.helperMissing)
        await m.performBulk(.manage)
        #expect(m.selection == [notes, pdf])
        // Flagged path: confirm, runner throws, ticks stay.
        m.toggleSelection(fetcher)
        await m.performBulk(.manage)
        await m.confirmFlaggedManage()
        #expect(m.selection == [notes, pdf, fetcher])
        // The next scan's rescan drops a vanished row from the ticks.
        var inv = try Fixtures.inventory("inventory-unmanaged.json")
        inv = Inventory(schema: inv.schema, runnerVersion: inv.runnerVersion, scannedAt: inv.scannedAt,
                        items: inv.items.filter { $0.id != pdf })
        fake.inventoryResult = .success(InventorySnapshot(inventory: inv, raw: try JSONEncoder().encode(inv)))
        await m.performBulk(.manage)
        await m.confirmFlaggedManage()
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

    @Test func a_flagged_confirm_dismissed_by_the_system_forgets_the_pending_ids() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, fake) = try await scanned(folder)
        m.toggleSelection(fetcher); m.toggleSelection(notes)
        await m.performBulk(.manage)
        #expect(m.pendingManageIDs == [fetcher, notes])
        let id = try #require(m.presentations.current?.id)
        m.presentations.didDismiss(id)  // not cancelFlagged
        #expect(m.pendingManageIDs == nil)
        await m.requestManageAll()
        #expect(m.flaggedConfirmButtonTitle == "Manage all")
        await m.confirmFlaggedManage()
        let all = ResultsSections.make(try #require(m.saved).snapshot.inventory, managementAllowed: true)
            .flatMap(\.rows).filter { $0.actions.contains(.manage) }.map(\.id)
        let file = ScanStore(folder: folder).fileURL
        #expect(manageCalls(fake) == [.manage(file, .ids(all), [])])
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

    @Test func the_verdict_chip_says_severity_to_assistive_technology() {
        #expect(CheckVerdict.fail(.critical).accessibilityLabel == "Fail, critical")
        #expect(CheckVerdict.fail(.warning).accessibilityLabel == "Fail, warning")
        #expect(CheckVerdict.notChecked.accessibilityLabel == "Not checked")
        #expect(CheckVerdict.none.accessibilityLabel == "")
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
