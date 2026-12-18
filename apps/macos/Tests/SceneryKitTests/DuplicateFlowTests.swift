import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!

private func client(_ executor: FakeExecutor) -> ProcessRunnerClient {
    ProcessRunnerClient(helper: helper, registry: registry, executor: executor, baseEnvironment: [:])
}

private let stray = "skill:claude-code:notes"
private let published = "skill:shared:notes"
private let pair = [stray, published]

/// `inventory-teams.json`, with the shared copy of notes turned into a synced copy (`own` says whose) when asked.
private func teamsRaw(synced own: Bool? = nil, strayReason: String = "slug_collision") throws -> Data {
    var object = try #require(try JSONSerialization.jsonObject(with: Fixtures.data("inventory-teams.json")) as? [String: Any])
    var items = try #require(object["items"] as? [[String: Any]])
    if let own, let i = items.firstIndex(where: { $0["id"] as? String == published }) {
        items[i]["sync"] = ["state": "synced", "own": own, "skill_id": "sk-notes"]
    }
    if let i = items.firstIndex(where: { $0["id"] as? String == stray }) {
        items[i]["sync"] = ["state": "held", "own": false, "reason": strayReason]
    }
    object["items"] = items
    return try JSONSerialization.data(withJSONObject: object)
}

private func teamsInventory(synced own: Bool? = nil, strayReason: String = "slug_collision") throws -> Inventory {
    try RunnerJSON.decoder().decode(Inventory.self, from: teamsRaw(synced: own, strayReason: strayReason))
}

private func notesRow(_ inv: Inventory) throws -> RowPresentation {
    let rows = ResultsSections.rows(inv, category: .all, managementAllowed: false, teamsMode: true)
    return try #require(rows.first { $0.name == "notes" })
}

private func notesDetail(_ inv: Inventory) throws -> DetailPresentation {
    try #require(DetailPresenter.make(copies: inv.items.filter { $0.name == "notes" }, managementAllowed: false,
                                      teamsMode: true))
}

// MARK: Decoding and the runner client

struct SyncCompareDecodingTests {
    @Test func compare_fixture_decodes_exactly() throws {
        let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare.json"))
        #expect(r.schema == 1 && r.command == "sync_compare" && r.presence == .fullRunner)
        #expect(r.result == .compared && r.message == "The copies differ." && r.name == "notes")
        #expect(r.id == stray && r.here == SyncCompareReport.CopyRef(id: stray, path: "~/.claude/skills/notes"))
        #expect(!r.truncated)
        let other = try #require(r.against.first)
        #expect(r.against.count == 1)
        #expect(other.id == published && other.path == "~/.agents/skills/notes" && other.published && other.own == true)
        #expect(other.files.map(\.path) == ["SKILL.md", "checklist.md", "icon.png", "reference.md"])
        #expect(other.files.map(\.status) == [.changed, .onlyHere, .changed, .same])
        let skill = other.files[0]
        #expect(skill.here?.text == "---\nname: notes\ndescription: Take notes.\n---\nMy copy.\n")
        #expect(skill.other?.text == "---\nname: notes\ndescription: Take notes.\n---\nSynced copy.\n")
        #expect(skill.here?.kind == .file && skill.here?.size == 54 && skill.here?.exec == false)
        #expect(skill.here?.sha256 == "5ca7c2c9c187dff3bb0166fea08595bbc121da042a69d25348177b339517d5aa")
        #expect(other.files[1].other == nil && other.files[1].here?.text == "- only in my copy\n")
        #expect(other.files[2].binaryOrLarge && other.files[2].here?.text == nil && !other.files[2].truncated)
    }

    @Test func refused_compare_has_no_copies() throws {
        let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare-refused.json"))
        #expect(r.result == .refused && r.name == nil && r.here == nil && r.against.isEmpty)
        #expect(r.message == "This copy is not waiting for a choice, so there is nothing to compare.")
    }

    @Test func use_fixture_decodes_used_and_replaced_and_own() throws {
        let r = try Fixtures.report("sync-use.json")
        #expect(r.command == "sync_choose" && r.own == true)
        #expect(r.results.map(\.result) == [.used, .replaced])
        #expect(r.setAside?.count == 2)
        #expect(try Fixtures.report("sync-choose.json").own == nil)
        #expect(try Fixtures.report("sync-use-refused.json").results.first?.result == .refused)
    }

    @Test func compare_argv_and_exit_codes() async throws {
        let exec = try FakeExecutor(fixture: "sync-compare.json")
        let r = try await client(exec).compareCopy(id: stray)
        #expect(exec.calls.first?.arguments == ["sync", "compare", stray, "--json"])
        #expect(r.exitCode == 0 && r.report.result == .compared)
        let refused = try await client(try FakeExecutor(fixture: "sync-compare-refused.json")).compareCopy(id: published)
        #expect(refused.exitCode == 2 && refused.report.result == .refused)
    }

    @Test func use_argv_and_exit_codes() async throws {
        for file in ["sync-use.json", "sync-use-refused.json"] {
            let exec = try FakeExecutor(fixture: file)
            let id = try Fixtures.entry(file).argv[3]
            let r = try await client(exec).useCopy(id: id)
            #expect(exec.calls.first?.arguments == ["sync", "choose", "--use", id, "--json"])
            #expect(r.exitCode == (try Fixtures.entry(file).exit), "\(file)")
        }
    }

    @Test func blank_exit_2_is_a_usage_error_and_a_signal_is_unreadable() async throws {
        await #expect(throws: RunnerError.usage(stderr: "bad")) {
            _ = try await client(FakeExecutor(exitCode: 2, stderr: "bad")).compareCopy(id: stray)
        }
        await #expect(throws: RunnerError.usage(stderr: "bad")) {
            _ = try await client(FakeExecutor(exitCode: 2, stderr: "bad")).useCopy(id: stray)
        }
        await #expect(throws: RunnerError.self) {
            _ = try await client(FakeExecutor(signal: true)).compareCopy(id: stray)
        }
        await #expect(throws: RunnerError.self) {
            _ = try await client(FakeExecutor(exitCode: 9, stdout: try Fixtures.data("sync-compare.json"))).compareCopy(id: stray)
        }
    }
}

// MARK: The chip, the row and the page

struct DuplicatePresentationTests {
    @Test func held_and_turned_off_read_disabled() {
        for (state, reason) in [(SyncState.held, "slug_collision"), (.held, "secrets_detected"), (.held, nil), (.turnedOff, nil)] {
            #expect(TeamsStatePresenter.label(ItemSync(state: state, reason: reason, own: false)) == "Off", "\(state)")
        }
        #expect(TeamsStatePresenter.label(ItemSync(state: .synced, own: true)) == "Portal")
        #expect(TeamsStatePresenter.label(ItemSync(state: .inReview, own: false)) == "Local")
    }

    @Test func a_duplicate_of_the_users_published_skill_offers_remove_duplicate_on_its_row() throws {
        let row = try notesRow(try teamsInventory(synced: true))
        #expect(row.actions.contains(.removeDuplicate) && row.actions.contains(.compareCopy) && row.actions.contains(.useCopy))
        #expect(!row.actions.contains(.chooseCopy))
        #expect(row.menuActions == [.details, .removeDuplicate, .compareCopy, .useCopy, .openInPortal])
        #expect(row.mark == .warning)
    }

    @Test func a_plain_pair_keeps_choose_a_copy_and_adds_compare() throws {
        let row = try notesRow(try teamsInventory())
        #expect(row.actions.contains(.chooseCopy) && row.actions.contains(.compareCopy))
        #expect(!row.actions.contains(.useCopy) && !row.actions.contains(.removeDuplicate))
        #expect(row.menuActions == [.details, .chooseCopy, .compareCopy, .openInPortal])
        #expect(row.mark == .warning)
    }

    @Test func beside_a_catalog_skill_only_compare_and_use_are_offered() throws {
        // The runner keeps only the user's own synced copy; a catalog skill's duplicate is used or compared.
        let row = try notesRow(try teamsInventory(synced: false))
        #expect(!row.actions.contains(.removeDuplicate) && !row.actions.contains(.chooseCopy))
        #expect(row.actions.contains(.compareCopy) && row.actions.contains(.useCopy))
    }

    @Test func another_hold_reason_is_not_a_duplicate() throws {
        let row = try notesRow(try teamsInventory(synced: true, strayReason: "secrets_detected"))
        #expect(!row.actions.contains(.removeDuplicate) && !row.actions.contains(.compareCopy))
        let detail = try notesDetail(try teamsInventory(synced: true, strayReason: "secrets_detected"))
        #expect(detail.stateReason == "Contains a secret")
        #expect(detail.mark == .warning)
        #expect(detail.holdLines == ["Remove the secret from the skill, then refresh."])
    }

    @Test func a_turned_off_own_skill_keeps_its_enable_button() throws {
        let inv = try teamsInventory()
        // Turned off: All tools lists it as Turned off, it does not wait on the user, and its page offers Turn on.
        let rows = ResultsSections.rows(inv, category: .all, managementAllowed: false, teamsMode: true)
        #expect(rows.first { $0.name == "parked" }?.status.word == "Turned off")
        let needed = ActionNeeded.rows(inv, teamsMode: true, managementAllowed: false, attention: [])
        #expect(!needed.contains { $0.name == "parked" })
        let parked = try #require(inv.items.first { $0.name == "parked" })
        #expect(DetailPresenter.make(parked, managementAllowed: false, teamsMode: true).actions.contains(.turnOn))
    }

    @Test func the_page_of_a_published_duplicate_says_why_and_where() throws {
        let d = try notesDetail(try teamsInventory(synced: true))
        #expect(d.stateReason == "Duplicate: another copy of this skill is already published.")
        #expect(d.holdLines == [
            "This copy is not in use: ~/.claude/skills/notes. Remove duplicate moves it to your backups. "
                + "To keep its changes instead, compare it with the published copy."])
        #expect(d.actions.contains(.removeDuplicate) && d.actions.contains(.compareCopy) && d.actions.contains(.useCopy))
    }

    @Test func the_page_of_a_plain_pair_names_both_copies() throws {
        let d = try notesDetail(try teamsInventory())
        #expect(d.stateReason == "Duplicate: two copies of this skill differ.")
        #expect(d.holdLines == [
            "Neither copy is in use until you choose: ~/.claude/skills/notes and ~/.agents/skills/notes. "
                + "Choose the copy to keep, or compare them first."])
    }

    @Test func duplicate_finds_the_copies() throws {
        let inv = try teamsInventory(synced: true)
        let rows = Dictionary(inv.items.map {
            ($0.id, RowPresenter.make($0, managementAllowed: false, teamsMode: true))
        }, uniquingKeysWith: { a, _ in a })
        let d = try #require(RowPresenter.duplicate(pair, rows: rows))
        #expect(d.publishedID == published && d.heldIDs == [stray] && d.own == true)
        #expect(d.compareID == stray)
        let plainInv = try teamsInventory()
        let plainRows = Dictionary(plainInv.items.map {
            ($0.id, RowPresenter.make($0, managementAllowed: false, teamsMode: true))
        }, uniquingKeysWith: { a, _ in a })
        let plain = try #require(RowPresenter.duplicate(pair, rows: plainRows))
        #expect(plain.publishedID == nil && plain.heldIDs == pair && plain.compareID == stray)
        #expect(RowPresenter.duplicate(["skill:shared:mine"], rows: rows) == nil)
    }
}

// MARK: The compare sheet's contents

struct ComparePresentationTests {
    private func report() throws -> SyncCompareReport {
        try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare.json"))
    }

    @Test func header_and_file_list() throws {
        let p = try #require(ComparePresentation.make(try report()))
        #expect(p.name == "notes")
        #expect(p.herePath == "~/.claude/skills/notes")
        #expect(p.others.count == 1)
        let o = p.others[0]
        #expect(o.label == "Published copy" && o.path == "~/.agents/skills/notes" && o.published && o.own == true)
        #expect(o.files.map(\.path) == ["SKILL.md", "checklist.md", "icon.png"])
        #expect(o.files.map(\.statusText) == ["Changed", "Only in this copy", "Changed"])
        #expect(o.unchanged == ["reference.md"])
        #expect(o.unchangedText == "1 unchanged file")
        #expect(p.truncatedNote == nil)
    }

    @Test func a_changed_text_file_is_a_unified_diff_published_to_this_copy() throws {
        let file = try #require(ComparePresentation.make(try report())?.others[0].files.first)
        guard case .diff(let hunks) = file.content else { Issue.record("expected a diff"); return }
        #expect(hunks.count == 1)
        #expect(hunks[0].lines.filter { $0.kind == .removed }.map(\.text) == ["Synced copy."])
        #expect(hunks[0].lines.filter { $0.kind == .added }.map(\.text) == ["My copy."])
        #expect(hunks[0].header == "@@ -2,4 +2,4 @@")
    }

    @Test func only_in_this_copy_is_all_added_and_binary_shows_sizes() throws {
        let files = try #require(ComparePresentation.make(try report())?.others[0].files)
        guard case .diff(let added) = files[1].content else { Issue.record("expected a diff"); return }
        #expect(added[0].lines.map(\.kind) == [.added])
        #expect(files[2].content == .notText(here: "6 bytes", other: "6 bytes"))
    }

    private func file(_ status: String, here: [String: Any]?, other: [String: Any]?, binary: Bool = false,
                      truncated: Bool = false) -> [String: Any] {
        ["path": "x", "status": status, "binary_or_large": binary, "truncated": truncated,
         "here": here ?? NSNull(), "other": other ?? NSNull()]
    }

    private func side(_ kind: String = "file", text: String? = nil, target: String? = nil, size: Int = 3,
                      exec: Bool = false) -> [String: Any] {
        ["kind": kind, "size": size, "sha256": "h", "exec": exec, "text": text ?? NSNull(), "target": target ?? NSNull()]
    }

    private func make(_ files: [[String: Any]], published: Bool = true, truncated: Bool = false) throws -> ComparePresentation {
        let object: [String: Any] = [
            "schema": 1, "command": "sync_compare", "presence": "full_runner", "id": stray, "result": "compared",
            "message": "", "name": "notes", "here": ["id": stray, "path": "~/a"], "truncated": truncated,
            "against": [["id": published ? "p" : "q", "path": "~/b", "published": published,
                         "own": published ? true : NSNull(), "files": files]]]
        let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: JSONSerialization.data(withJSONObject: object))
        return try #require(ComparePresentation.make(r))
    }

    @Test func links_folders_exec_bits_truncation_and_the_plain_pair_wording() throws {
        let p = try make([
            file("changed", here: side("symlink", target: "~/one"), other: side("symlink", target: "~/two")),
            file("only_other", here: nil, other: side("dir")),
            file("changed", here: side(text: "a\n", exec: true), other: side(text: "a\n")),
            file("changed", here: side(), other: side(), truncated: true),
            file("same", here: side(), other: side()), file("same", here: side(), other: side()),
        ], published: false, truncated: true)
        let o = p.others[0]
        #expect(o.label == "Other copy")
        #expect(o.files[0].content == .link(here: "~/one", other: "~/two"))
        #expect(o.files[1].statusText == "Only in the other copy" && o.files[1].content == .folder)
        #expect(o.files[2].content == .execOnly)
        #expect(o.files[3].content == .truncated)
        #expect(o.unchangedText == "2 unchanged files")
        #expect(p.truncatedNote == "Some files are too large to show here, so their text is left out.")
        let pub = try make([file("only_other", here: nil, other: side(text: "z\n"))])
        #expect(pub.others[0].files[0].statusText == "Only in the published copy")
        guard case .diff(let h) = pub.others[0].files[0].content else { Issue.record("expected a diff"); return }
        #expect(h[0].lines.map(\.kind) == [.removed])
    }

    @Test func a_secret_named_file_is_withheld_never_binary() throws {
        var f = file("changed", here: side(size: 12), other: side(size: 40), binary: true)
        f["path"] = ".env"
        f["withheld"] = "secret_name"
        var plain = file("changed", here: side(), other: side(), binary: true)
        plain["path"] = "icon.png"
        let p = try make([f, plain])
        #expect(p.others[0].files[0].content == .withheld(here: "12 bytes", other: "40 bytes"))
        #expect(p.others[0].files[1].content == .notText(here: "3 bytes", other: "3 bytes"))
        #expect(Copy.text(.compareWithheld) == "Not shown: this file's name suggests it holds a secret.")
        let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare.json"))
        #expect(r.against[0].files.allSatisfy { $0.withheld == nil })
    }

    @Test func a_text_over_the_line_cap_is_too_large() throws {
        let big = (0...LineDiff.lineCap).map { "\($0)\n" }.joined()
        let p = try make([file("changed", here: side(text: big), other: side(text: "x\n"))])
        #expect(p.others[0].files[0].content == .tooLarge)
    }

    @Test func a_refused_report_makes_no_sheet() throws {
        let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare-refused.json"))
        #expect(ComparePresentation.make(r) == nil)
    }
}

// MARK: The app model

@MainActor
struct DuplicateFlowModelTests {
    final class Opened: @unchecked Sendable { var urls: [URL] = [] }

    private func status() throws -> RunnerStatus {
        let s = try Fixtures.status("status-user-agent-signed-in.json")
        return RunnerStatus(schema: 1, presence: s.presence, signedIn: true, user: nil, org: nil, registry: s.registry,
                            daemonRunning: true, installKind: .userAgent, mdmManaged: false, managed: s.managed,
                            lastSync: nil, backupLocation: nil, daemonVersion: "2.9.0", signIn: .ok)
    }

    private func fake(synced own: Bool?) throws -> FakeRunnerClient {
        let f = try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json")
        let raw = try teamsRaw(synced: own)
        f.inventoryResult = .success(InventorySnapshot(inventory: try RunnerJSON.decoder().decode(Inventory.self, from: raw), raw: raw))
        f.chooseCopyResult = .success(try Fixtures.syncChoose("sync-choose.json"))
        f.compareResult = .success(SyncCompareResult(
            report: try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare.json")), exitCode: 0))
        f.useResult = .success(try Fixtures.syncChoose("sync-use.json"))
        return f
    }

    private func model(_ folder: AppFolder, _ f: FakeRunnerClient, opened: Opened = Opened(),
                       revealed: Opened = Opened()) async throws -> AppModel {
        let snapshot = try f.inventoryResult.get()
        _ = try ScanStore(folder: folder).save(snapshot)
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: FakeHandoverClient(status: .success(try status())),
                         bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator(),
                         urlOpener: { opened.urls.append($0) }, revealCopy: { revealed.urls.append($0) })
        await m.start()
        return m
    }

    private func current(_ m: AppModel) -> Presentation? { m.presentations.current?.presentation }

    @Test func launching_runs_no_compare_or_use() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        _ = try await model(folder, f)
        #expect(!f.calls.contains { if case .compareCopy = $0 { return true }; if case .useCopy = $0 { return true }; return false })
    }

    @Test func remove_duplicate_keeps_the_published_copy_in_one_click() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let m = try await model(folder, f)
        _ = await m.perform(.removeDuplicate, on: pair)
        #expect(f.calls.contains(.chooseCopy(published)))
        #expect(current(m) == nil)
        let note = try #require(m.actionMessage)
        #expect(note == "Kept the Shared copy of notes. The other copy is in your backups "
            + "(~/Library/Application Support/Scenery/restore-backups/TS/adopted/notes). Restore original setup puts it back.")
    }

    @Test func remove_duplicate_is_not_run_for_a_plain_pair_or_a_catalog_skill() async throws {
        for own in [nil, false] as [Bool?] {
            let folder = tempFolder(); defer { cleanUp(folder) }
            let f = try fake(synced: own)
            let m = try await model(folder, f)
            _ = await m.perform(.removeDuplicate, on: pair)
            #expect(!f.calls.contains { if case .chooseCopy = $0 { return true } else { return false } })
        }
    }

    @Test func compare_opens_the_sheet_with_the_runners_report() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let m = try await model(folder, f)
        _ = await m.perform(.compareCopy, on: pair)
        #expect(f.calls.contains(.compareCopy(stray)))
        guard case .compareCopy(let p)? = current(m) else { Issue.record("no compare sheet"); return }
        #expect(p.herePath == "~/.claude/skills/notes" && p.others.first?.label == "Published copy")
        #expect(p.canRemoveDuplicate && p.canUse)
        m.closeCompare()
        #expect(current(m) == nil)
    }

    @Test func compare_of_a_plain_pair_offers_neither_use_nor_remove() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: nil)
        let m = try await model(folder, f)
        _ = await m.perform(.compareCopy, on: pair)
        #expect(f.calls.contains(.compareCopy(stray)))
        guard case .compareCopy(let p)? = current(m) else { Issue.record("no compare sheet"); return }
        #expect(!p.canRemoveDuplicate && !p.canUse)
    }

    @Test func a_refused_compare_shows_the_runners_words() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        f.compareResult = .success(SyncCompareResult(
            report: try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data("sync-compare-refused.json")),
            exitCode: 2))
        let m = try await model(folder, f)
        _ = await m.perform(.compareCopy, on: pair)
        #expect(current(m) == nil)
        #expect(m.actionMessage == "This copy is not waiting for a choice, so there is nothing to compare.")
    }

    @Test func remove_duplicate_from_the_compare_sheet() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let m = try await model(folder, f)
        _ = await m.perform(.compareCopy, on: pair)
        await m.compareRemoveDuplicate()
        // It cannot be undone in the app: the confirmation follows the compare sheet, and nothing runs before it.
        #expect(!f.calls.contains(.chooseCopy(published)))
        viewReportsDismissed(m.presentations)
        #expect(current(m) == .removeDuplicateConfirm(pair))
        await m.answer(.confirm, to: .removeDuplicateConfirm(pair))
        #expect(f.calls.contains(.chooseCopy(published)))
        viewReportsDismissed(m.presentations)
        #expect(current(m) == nil)
    }

    /// Remove duplicate cannot be undone in the app (only a whole-Mac restore brings the copy back): the row's
    /// button, its menu and the page ask first, say so, and run nothing until confirmed.
    @Test func remove_duplicate_asks_first_and_cancel_runs_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let m = try await model(folder, f)
        await m.request(.removeDuplicate, on: pair)
        #expect(current(m) == .removeDuplicateConfirm(pair))
        #expect(!f.calls.contains(.chooseCopy(published)), "nothing runs before the answer")
        let c = try #require(m.confirmation(for: .removeDuplicateConfirm(pair)))
        #expect(c.title == "Remove the duplicate of notes?")
        #expect(c.message.contains("~/.claude/skills/notes") && c.message.contains("There is no Undo for this. The copy stays in Scenery's backups.") && !c.message.contains("Restore original setup"))
        #expect(c.confirmLabel == "Remove duplicate" && c.isIrreversible && c.defaultChoice == nil)
        await m.answer(.cancel, to: .removeDuplicateConfirm(pair))
        viewReportsDismissed(m.presentations)
        #expect(current(m) == nil)
        #expect(!f.calls.contains(.chooseCopy(published)))
        // Asked again and confirmed: it runs.
        await m.request(.removeDuplicate, on: pair)
        await m.answer(.confirm, to: .removeDuplicateConfirm(pair))
        #expect(f.calls.contains(.chooseCopy(published)))
    }

    @Test func use_asks_first_with_no_default() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let m = try await model(folder, f)
        _ = await m.perform(.useCopy, on: pair)
        let p = try #require(current(m))
        guard case .useCopyConfirm(let request) = p else { Issue.record("no confirmation"); return }
        #expect(request.heldID == stray && request.own == true)
        let c = try #require(m.confirmation(for: p))
        #expect(c.defaultChoice == nil && c.choice(for: .returnKey) == nil && c.choice(for: .escape) == .cancel
            && c.isIrreversible)
        #expect(c.title == "Use this copy of notes instead?")
        #expect(c.confirmLabel == "Use this copy")
        #expect(c.message == "The content of this copy (~/.claude/skills/notes) replaces the published copy's content "
            + "on this Mac. Both are backed up first, and Restore original setup brings them back. "
            + "Scenery uploads it as a new private version.")
        await m.answer(.cancel, to: p)
        #expect(!f.calls.contains(.useCopy(stray)))
        #expect(current(m) == nil)
    }

    @Test func use_runs_and_shows_the_runners_words_and_the_backups() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let revealed = Opened()
        let m = try await model(folder, f, revealed: revealed)
        _ = await m.perform(.useCopy, on: pair)
        let p = try #require(current(m))
        await m.answer(.confirm, to: p)
        #expect(f.calls.contains(.useCopy(stray)))
        let notice = try #require(m.useCopyNotice)
        let report = try Fixtures.report("sync-use.json")
        #expect(notice.lines == report.results.map(\.message))
        #expect(notice.backups == report.setAside)
        #expect(notice.portalItemID == nil)
        #expect(m.lastSummary == nil)
        m.showBackupInFinder(notice.backups[0])
        #expect(revealed.urls == [URL(fileURLWithPath: "/Users/ada/Library/Application Support/Scenery/restore-backups/TS/sync-use/notes")])
        m.dismissSummary()
        #expect(m.useCopyNotice == nil)
    }

    @Test func a_catalog_skill_says_branch_and_offers_the_portal() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: false)
        var use = try Fixtures.syncChoose("sync-use.json")
        use = LocalCommandResult(report: LocalReport(schema: 1, command: "sync_choose", presence: .fullRunner,
                                                     results: use.report.results, setAside: use.report.setAside, own: false),
                                 exitCode: 0)
        f.useResult = .success(use)
        let opened = Opened()
        let m = try await model(folder, f, opened: opened)
        _ = await m.perform(.useCopy, on: pair)
        let p = try #require(current(m))
        let c = try #require(m.confirmation(for: p))
        #expect(c.message.hasSuffix("Scenery saves it as a private branch. Submit it for IT review from the portal."))
        await m.answer(.confirm, to: p)
        let notice = try #require(m.useCopyNotice)
        #expect(notice.portalItemID == published)
        m.openUseCopyPortal()
        #expect(opened.urls.count == 1)
    }

    @Test func a_refused_use_shows_the_runners_message() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        f.useResult = .success(try Fixtures.syncChoose("sync-use-refused.json"))
        let m = try await model(folder, f)
        _ = await m.perform(.useCopy, on: pair)
        await m.answer(.confirm, to: try #require(current(m)))
        #expect(m.useCopyNotice == nil)
        let lines = ActionSummarizer.lines(try #require(m.lastSummary))
        #expect(lines.contains { $0.contains("This copy is not waiting for a choice; nothing was changed.") })
    }

    @Test func use_from_the_compare_sheet_asks_first() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let f = try fake(synced: true)
        let m = try await model(folder, f)
        _ = await m.perform(.compareCopy, on: pair)
        m.compareUseCopy()
        viewReportsDismissed(m.presentations)
        guard case .useCopyConfirm(let r)? = current(m) else { Issue.record("no confirmation"); return }
        #expect(r.heldID == stray)
        #expect(!f.calls.contains(.useCopy(stray)))
    }
}
