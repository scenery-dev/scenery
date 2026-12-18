import Foundation
import Testing
@testable import SceneryKit

private func teamsItem(_ name: String, _ state: SyncState, reason: String? = nil, kind: ItemKind = .skill,
                       client: String = "shared", itemState: ItemState = .managed) -> InventoryItem {
    let b = makeItem(kind: kind, client: client, name: name, state: itemState)
    return InventoryItem(id: b.id, kind: b.kind, client: b.client, name: b.name, path: b.path, contentHash: nil,
                         state: b.state, enabled: nil, marketplace: nil, protected: false, paidOnly: false,
                         check: b.check, sync: ItemSync(state: state, reason: reason, skillId: "sk-\(name)", own: true))
}

private func inv(_ items: [InventoryItem]) -> Inventory {
    Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-14T10:00:00Z", items: items)
}

private let critical = [makeFinding("sends data to an unknown server", severity: .critical)]
private let high = [makeFinding("reads your shell history", severity: .high)]

private func actionRow(_ mark: RowMark) -> ActionNeededRow {
    ActionNeededRow(id: "\(mark)", ids: ["\(mark)"], name: "n", kindLabel: "Skill", mark: mark, markHelp: "", reason: "r",
                    button: .details, status: ToolStatus.empty, check: CheckWord.make(.none))
}

struct RowMarkTests {
    // MARK: The sidebar badge

    @Test func the_action_needed_badge_takes_the_worst_row() {
        #expect(ActionNeeded.badge([]) == nil)
        #expect(ActionNeeded.badge([actionRow(.warning), actionRow(.local)]) == .warning)
        #expect(ActionNeeded.badge([actionRow(.local)]) == .warning)
        #expect(ActionNeeded.badge([actionRow(.warning), actionRow(.critical)]) == .critical)
    }

    // MARK: The mapping

    @Test func every_sync_state_has_its_mark_in_teams_mode() {
        let table: [(SyncState, RowMark)] = [
            (.synced, .online), (.approved, .online), (.tracked, .local), (.notSent, .syncing), (.inReview, .syncing),
            (.held, .warning), (.rejected, .warning), (.turnedOff, .warning), (.failed, .critical), (.blocked, .critical),
            (.unknown, .none),
        ]
        for (state, mark) in table {
            #expect(RowMark.teams(ItemSync(state: state, own: false)) == mark, "\(state)")
            let row = RowPresenter.make(teamsItem("x", state, itemState: state == .turnedOff ? .disabled : .managed),
                                        managementAllowed: false, teamsMode: true)
            #expect(row.mark == mark, "row \(state)")
        }
        #expect(RowMark.teams(nil) == .none)
        // The runner could not read the state: no mark.
        let unreadable = RowPresenter.make(teamsItem("x", .synced), managementAllowed: false, teamsMode: true,
                                           syncUnavailable: true)
        #expect(unreadable.mark == .none)
        // An MCP server on Teams has no lock.
        let mcp = RowPresenter.make(teamsItem("gh", .synced, kind: .mcp, client: "claude-code"),
                                    managementAllowed: false, teamsMode: true)
        #expect(mcp.mark == .online)
    }

    @Test func the_tooltip_says_why_in_teams_mode() {
        let held = RowPresenter.make(teamsItem("x", .held, reason: "slug_collision"), managementAllowed: false, teamsMode: true)
        #expect(held.markHelp == "Warning: Copies differ")
        let review = RowPresenter.make(teamsItem("x", .inReview), managementAllowed: false, teamsMode: true)
        #expect(review.markHelp == "Syncing: Waiting for IT review")
        let synced = RowPresenter.make(teamsItem("x", .synced), managementAllowed: false, teamsMode: true)
        #expect(synced.markHelp == RowMark.online.help)
    }

    @Test func free_mode_shows_only_alerts_and_the_teams_lock() {
        func mark(_ item: InventoryItem) -> RowMark { RowPresenter.make(item, managementAllowed: true).mark }
        #expect(mark(makeItem(client: "shared", name: "a", state: .managed)) == .none)
        #expect(mark(makeItem(client: "shared", name: "a", state: .managed, status: .findings, worst: .critical,
                              findings: critical)) == .critical)
        #expect(mark(makeItem(client: "shared", name: "a", state: .managed, status: .findings, worst: .high,
                              findings: high)) == .warning)
        // Turned off earlier, no finding: a warning; with a critical finding the worse alert wins.
        #expect(mark(makeItem(client: "shared", name: "a", state: .disabled)) == .warning)
        #expect(mark(makeItem(client: "shared", name: "a", state: .disabled, status: .findings, worst: .critical,
                              findings: critical)) == .critical)
        // An MCP server: the lock; with a finding, the alert replaces it.
        #expect(mark(makeItem(kind: .mcp, name: "gh")) == .teamsFeature)
        #expect(mark(makeItem(kind: .mcp, name: "gh", status: .findings, worst: .high, findings: high)) == .warning)
        // Never online, local or syncing in free mode, whatever the item says.
        for state in [ItemState.managed, .synced, .unmanaged, .disabled, .unknown] {
            #expect(![.online, .local, .syncing].contains(mark(makeItem(name: "x", state: state))), "\(state)")
        }
        // The tooltip names the finding.
        let failing = RowPresenter.make(makeItem(client: "shared", name: "a", state: .managed, status: .findings,
                                                 worst: .critical, findings: critical), managementAllowed: true)
        #expect(failing.markHelp == "Critical: sends data to an unknown server")
    }

    @Test func a_merged_row_keeps_the_worst_state() {
        // Teams: today's rule (the worst sync state by rank), then its mark.
        let rows = ResultsSections.rows(inv([teamsItem("n", .synced, client: "shared"),
                                             teamsItem("n", .inReview, client: "claude-code")]),
                                        managementAllowed: false, teamsMode: true)
        #expect(rows.count == 1 && rows[0].mark == .syncing)
        let failed = ResultsSections.rows(inv([teamsItem("n", .held, reason: "slug_collision", client: "shared"),
                                               teamsItem("n", .failed, client: "claude-code")]),
                                          managementAllowed: false, teamsMode: true)
        #expect(failed[0].mark == .warning)  // held outranks failed in today's rule
        // Free: the worst copy's mark.
        let free = ResultsSections.rows(inv([
            makeItem(client: "shared", name: "n", state: .managed),
            makeItem(client: "claude-code", name: "n", state: .managed, status: .findings, worst: .high, findings: high),
            makeItem(client: "cursor", name: "n", state: .managed, status: .findings, worst: .critical, findings: critical),
        ]), managementAllowed: true)
        #expect(free[0].mark == .critical)
    }

    @Test func every_mark_has_words_for_voiceover_and_a_tooltip() {
        for mark in RowMark.allCases where mark != .none {
            #expect(!mark.label.isEmpty && !mark.help.isEmpty, "\(mark)")
            #expect(mark.help.hasPrefix(mark.label), "\(mark)")
        }
        #expect(Set(RowMark.allCases.filter { $0 != .none }.map(\.label)).count == 6)
    }

    @Test func mark_colours_are_muted_and_readable_in_both_appearances() {
        func lum(_ hex: UInt32) -> Double {
            func c(_ v: UInt32) -> Double {
                let x = Double(v & 0xFF) / 255
                return x <= 0.03928 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4)
            }
            return 0.2126 * c(hex >> 16) + 0.7152 * c(hex >> 8) + 0.0722 * c(hex)
        }
        func ratio(_ a: UInt32, _ b: UInt32) -> Double {
            let (hi, lo) = (max(lum(a), lum(b)), min(lum(a), lum(b)))
            return (hi + 0.05) / (lo + 0.05)
        }
        // A mark's contrast is measured on the colour that draws its edge: the cue mark's ring (light) and
        // the hollow marks' control edge; filled marks are their own edge.
        func blend(_ s: ThemeShade, over bg: UInt32) -> UInt32 {
            func ch(_ shift: UInt32) -> UInt32 {
                let f = Double((s.hex >> shift) & 0xFF), b = Double((bg >> shift) & 0xFF)
                return UInt32((f * s.alpha + b * (1 - s.alpha)).rounded())
            }
            return ch(16) << 16 | ch(8) << 8 | ch(0)
        }
        for dark in [false, true] {
            let surface = Theme.Tokens.surface.shade(dark: dark).hex
            for mark in RowMark.allCases where mark != .none {
                let token = try! #require(Theme.MarkTokens.token(mark))
                var edge = token.shade(dark: dark)
                if mark == .warning && !dark { edge = Theme.MarkTokens.warningEdge.light }
                #expect(ratio(blend(edge, over: surface), surface) >= 3, "\(mark) dark \(dark)")
            }
        }
        #expect(Theme.MarkTokens.token(.none) == nil)
        // Warning and critical differ from each other and from the calm marks.
        let light = [RowMark.online, .local, .warning, .critical].map { Theme.MarkTokens.token($0)!.light.hex }
        #expect(Set(light).count == 4)
    }

    // MARK: What All tools lists

    @Test func a_blocked_tool_is_listed_as_revoked_and_not_in_action_needed() {
        let i = inv([teamsItem("ok", .synced), teamsItem("old-deploy", .blocked, reason: "revoked")])
        let all = ResultsSections.rows(i, category: .all, managementAllowed: false, teamsMode: true)
        #expect(all.map(\.name) == ["ok", "old-deploy"])
        #expect(all.last?.status.word == "Revoked")
        #expect(ResultsSections.categoryCounts(i, teamsMode: true)[.all] == 2)
        #expect(ResultsSections.displayCounts(i, teamsMode: true).skills == 2)
        // Revoked does not wait on the user: not in Action needed, not in the count, even when sync attention lists it.
        #expect(ActionNeeded.rows(i, teamsMode: true, managementAllowed: false).isEmpty)
        let attention = [SyncAttentionItem(id: i.items[1].id, kind: .skill, name: "old-deploy", state: .blocked)]
        #expect(ActionNeeded.rows(i, teamsMode: true, managementAllowed: false, attention: attention).isEmpty)
        // Its page says so and offers no Remove.
        let page = DetailPresenter.make(i.items[1], managementAllowed: false, teamsMode: true)
        #expect(page.stateWords == Copy.text(.detailBlockedNote) && !page.actions.contains(.remove))
    }

    @Test func teams_action_needed_is_only_what_is_held() {
        let i = inv([teamsItem("a", .held, reason: "secrets_detected"), teamsItem("b", .blocked)])
        let attention = [SyncAttentionItem(id: i.items[0].id, kind: .skill, name: "a", state: .held, reason: "secrets_detected"),
                         SyncAttentionItem(id: i.items[1].id, kind: .skill, name: "b", state: .blocked),
                         // Not in the scan: the security check refused it (Held), or an ordinary failure (Syncing).
                         SyncAttentionItem(id: "skill:shared:gone", kind: .skill, name: "gone", state: .failed,
                                           reason: "scan_rejected"),
                         SyncAttentionItem(id: "skill:shared:retry", kind: .skill, name: "retry", state: .failed,
                                           reason: "network")]
        let rows = ActionNeeded.rows(i, teamsMode: true, managementAllowed: false, attention: attention)
        // The blocked tool (Revoked) and the retrying one (Syncing) do not wait on the user.
        // Critical first: the refused sync the scan does not list yet (nothing to open), then the held one.
        #expect(rows.map(\.name) == ["gone", "a"])
        #expect(rows[1].reason == "Contains a secret." && rows[1].mark == .warning)
        #expect(rows.allSatisfy { $0.status.word == "Held" })
        #expect(rows[0].button == nil)
    }

    @Test func plugins_off_in_claude_code_are_listed_as_turned_off_and_claude_codes_own_plugins_are_removable_in_free_mode() {
        let off = makeItem(id: "plugin:claude-code:off@m", kind: .plugin, name: "off@m", enabled: false)
        let on = makeItem(id: "plugin:claude-code:on@m", kind: .plugin, name: "on@m", enabled: true)
        let turnedOffEarlier = makeItem(id: "plugin:claude-code:was@m", kind: .plugin, name: "was@m", state: .disabled,
                                        enabled: false)
        let i = inv([off, on, turnedOffEarlier])
        for teams in [false, true] {
            let rows = ResultsSections.rows(i, category: .all, managementAllowed: !teams, teamsMode: teams)
            #expect(rows.map(\.name) == ["off@m", "on@m", "was@m"], "teams \(teams)")
            #expect(ResultsSections.categoryCounts(i, teamsMode: teams, managementAllowed: !teams)[.plugins] == 3)
            if !teams { #expect(rows.map(\.status.word) == ["Turned off", "Installed", "Turned off"]) }
        }
        // Free mode: Remove (the runner keeps it in the Archive), no "cannot remove" note.
        let row = RowPresenter.make(on, managementAllowed: true)
        #expect(row.removable)
        #expect(DetailPresenter.make(on, managementAllowed: true).removalNote == nil)
        // Teams mode and a full runner: the runner removes only what Scenery installed.
        #expect(!RowPresenter.make(on, managementAllowed: false, teamsMode: true).removable)
        #expect(DetailPresenter.make(on, managementAllowed: false, teamsMode: true).removalNote
                == Copy.text(.detailNotRemovableClaudePlugin))
        #expect(!RowPresenter.make(on, managementAllowed: false).removable)
        // Free Action needed: only the one turned off earlier, never the one off in Claude Code.
        #expect(ActionNeeded.rows(i, teamsMode: false, managementAllowed: true).map(\.name) == ["was@m"])
    }

    // MARK: Free-mode Action needed

    @Test func free_action_needed_lists_findings_found_skills_and_tools_turned_off_earlier() {
        let i = inv([
            makeItem(id: "skill:shared:clean", client: "shared", name: "clean", state: .managed),
            makeItem(id: "skill:shared:fetcher", client: "shared", name: "fetcher", state: .managed,
                     status: .findings, worst: .critical, findings: critical),
            makeItem(id: "skill:shared:old", client: "shared", name: "old", state: .disabled),
            // Found once: Add to Scenery.
            makeItem(id: "skill:claude-code:summarize", name: "summarize", state: .unmanaged, hash: "s1"),
            // Copies differ: Choose a copy.
            makeItem(id: "skill:claude-code:notes", name: "notes", state: .unmanaged, hash: "n1"),
            makeItem(id: "skill:cursor:notes", client: "cursor", name: "notes", state: .unmanaged, hash: "n2"),
            // An MCP server alone never waits here.
            makeItem(kind: .mcp, name: "github"),
            makeItem(id: "plugin:claude-code:shy@m", kind: .plugin, name: "shy@m", enabled: false),
        ])
        let rows = ActionNeeded.rows(i, teamsMode: false, managementAllowed: true)
        #expect(rows.map(\.name) == ["fetcher", "old", "notes", "summarize"])
        let by = Dictionary(uniqueKeysWithValues: rows.map { ($0.name, $0) })
        #expect(by["fetcher"]?.reason == "Failed the check: sends data to an unknown server." && by["fetcher"]?.button == .details)
        #expect(by["fetcher"]?.mark == .critical)
        #expect(by["old"]?.reason == "Turned off earlier." && by["old"]?.mark == .warning && by["old"]?.button == .details)
        #expect(by["notes"]?.button == .chooseCopy && by["notes"]?.ids.count == 2)
        #expect(by["summarize"]?.button == .addToScenery && by["summarize"]?.reason == "Found on this Mac, not added yet.")
        #expect(by["summarize"]?.mark == .local && by["summarize"]?.markHelp == Copy.text(.markFoundHelp))
        // All tools lists every tool, the found and turned-off ones too.
        let all = ResultsSections.rows(i, category: .all, managementAllowed: true).map(\.name)
        #expect(all == ["clean", "fetcher", "notes", "old", "summarize", "shy@m", "github"])
        #expect(ResultsSections.categoryCounts(i, managementAllowed: true)[.all] == 7)
        // A conflict the last run left alone reads Choose a copy even when the hashes are unknown.
        let same = inv([makeItem(id: "skill:claude-code:x", name: "x", state: .unmanaged)])
        #expect(ActionNeeded.rows(same, teamsMode: false, managementAllowed: true).first?.button == .addToScenery)
        #expect(ActionNeeded.rows(same, teamsMode: false, managementAllowed: true,
                                  conflicted: ["skill:claude-code:x"]).first?.button == .chooseCopy)
    }

    // MARK: Managed copy beside a different unmanaged copy

    @Test func managed_copy_beside_a_different_unmanaged_copy_is_a_warning_in_both_lists() {
        let i = inv([
            makeItem(id: "skill:shared:notes", client: "shared", name: "notes", state: .managed, hash: "m1"),
            makeItem(id: "skill:cursor:notes", client: "cursor", name: "notes", state: .unmanaged, hash: "u1"),
            // No managed copy at all: unchanged.
            makeItem(id: "skill:claude-code:release-notes", name: "release-notes", state: .unmanaged, hash: "r1"),
            makeItem(id: "skill:cursor:release-notes", client: "cursor", name: "release-notes", state: .unmanaged, hash: "r2"),
            // Same content as the managed copy: nothing to raise.
            makeItem(id: "skill:shared:same", client: "shared", name: "same", state: .managed, hash: "s1"),
            makeItem(id: "skill:cursor:same", client: "cursor", name: "same", state: .unmanaged, hash: "s1"),
        ])
        let rows = ActionNeeded.rows(i, teamsMode: false, managementAllowed: true)
        #expect(rows.map(\.name) == ["notes", "release-notes"])
        let by = Dictionary(uniqueKeysWithValues: rows.map { ($0.name, $0) })
        let notes = by["notes"]
        #expect(notes?.mark == .warning && notes?.button == .chooseCopy && notes?.ids.count == 2)
        #expect(notes?.reason == "Another copy of this skill is different. Choose which one to keep.")
        #expect(notes?.markHelp == RowMark.help(.warning, reason: notes?.reason))
        let found = by["release-notes"]
        #expect(found?.mark == .local && found?.reason == "Found on this Mac, not added yet.")
        #expect(found?.button == .chooseCopy)
        let all = ResultsSections.rows(i, category: .all, managementAllowed: true)
        #expect(all.map(\.name) == ["notes", "release-notes", "same"])
        #expect(all[0].mark == .warning && all[0].markHelp == notes?.markHelp && all[0].removable)
        #expect(all[0].status.word == "Held")
        #expect(all[2].mark == .none && all[2].status.word == "Installed")
    }

    @MainActor
    @Test func the_sidebar_count_is_the_action_needed_list_in_free_mode() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let fake = try FakeRunnerClient(inventory: "inventory-unmanaged.json")
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        #expect(!m.isTeamsMode)
        #expect(m.needsYouCount == m.actionNeededRows.count && m.needsYouCount > 0)
        // The row is always there; selecting it shows the list, with nothing to tick.
        m.selectSidebar(.category(.needsYou))
        #expect(m.sidebarSelection == .needsYou && m.selectableIDs.isEmpty)
        // Details opens the tool's page, also for a skill not in All tools.
        let found = try #require(m.actionNeededRows.first { $0.button == .addToScenery || $0.button == .chooseCopy })
        m.showDetail(found.id)
        #expect(m.detail?.actions.contains(.manage) == true)
        #expect(m.detail?.stateWords == Copy.text(.markFoundHelp))
    }
}
