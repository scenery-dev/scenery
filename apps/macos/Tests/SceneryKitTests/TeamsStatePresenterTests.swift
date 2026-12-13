import Foundation
import Testing
@testable import SceneryKit

private func sync(_ state: SyncState, reason: String? = nil) -> ItemSync {
    ItemSync(state: state, reason: reason, own: false)
}

private func teamsItem(_ state: SyncState, reason: String? = nil, client: String = "claude-code",
                       kind: ItemKind = .skill, name: String = "thing", itemState: ItemState = .unmanaged) -> InventoryItem {
    let base = makeItem(kind: kind, client: client, name: name, state: itemState)
    return InventoryItem(id: base.id, kind: base.kind, client: base.client, name: base.name, path: base.path,
                         contentHash: nil, state: base.state, enabled: base.enabled, marketplace: nil,
                         protected: false, paidOnly: false, check: base.check, sync: sync(state, reason: reason))
}

private extension RowPresentation {
    func withSync(_ s: ItemSync?) -> RowPresentation { var r = self; r.sync = s; return r }
}

struct TeamsStatePresenterTests {
    @Test func chip_is_portal_or_local() {
        let table: [(SyncState, String, ChipTone)] = [
            (.synced, "Portal", .green), (.approved, "Portal", .green),
            (.tracked, "Local", .gray), (.notSent, "Local", .gray), (.inReview, "Local", .gray),
            (.rejected, "Local", .gray), (.blocked, "Local", .gray), (.failed, "Local", .gray),
            (.held, "Local", .gray), (.turnedOff, "Local", .gray),
        ]
        for (state, text, tone) in table {
            let chip = TeamsStatePresenter.chip(sync(state, reason: state == .held ? "slug_collision" : nil))
            #expect(chip?.text == text, "\(state)")
            #expect(chip?.tone == tone, "\(state)")
            #expect(chip?.symbol == (text == "Portal" ? Theme.Symbol.portal : Theme.Symbol.local), "\(state)")
        }
    }

    @Test func reason_line_keeps_the_old_wording() {
        let table: [(SyncState, String?, String?)] = [
            (.synced, nil, nil), (.approved, nil, nil), (.tracked, nil, nil), (.notSent, nil, nil),
            (.unknown, nil, nil),
            (.inReview, nil, "Waiting for IT review"), (.rejected, nil, "Not approved by IT"),
            (.blocked, nil, "Blocked by IT"), (.failed, nil, "Couldn't sync"), (.turnedOff, nil, "Turned off"),
            (.held, "slug_collision", "Copies differ"), (.held, "secrets_detected", "Contains a secret"),
            (.held, "contains_symlink", "Links to a file elsewhere"), (.held, "pack_refused", "Links to a file elsewhere"),
            (.held, "suspicious", "Flagged by the check"), (.held, "duplicate_slug", "Same name as another skill"),
            (.held, "unreadable", "Can't be read"), (.held, "whatever", "Held by Scenery"), (.held, nil, "Held by Scenery"),
        ]
        for (state, reason, text) in table {
            #expect(TeamsStatePresenter.reason(sync(state, reason: reason)) == text, "\(state) \(reason ?? "nil")")
        }
        #expect(TeamsStatePresenter.reason(nil) == nil)
    }

    /// The menu's "Needs you" lines are pinned: the wording is the reason in lower case.
    @Test func menu_words_for_each_attention_state() {
        let table: [(SyncState, String?, String)] = [
            (.inReview, nil, "waiting for IT review"), (.rejected, nil, "not approved by IT"),
            (.blocked, nil, "blocked by IT"), (.failed, nil, "couldn't sync"), (.turnedOff, nil, "turned off"),
            (.held, "slug_collision", "copies differ"), (.held, "secrets_detected", "contains a secret"),
            (.held, "contains_symlink", "links to a file elsewhere"), (.held, "suspicious", "flagged by the check"),
            (.held, "duplicate_slug", "same name as another skill"), (.held, "unreadable", "can't be read"),
            (.held, nil, "held by Scenery"),
        ]
        for (state, reason, words) in table {
            #expect(TeamsStatePresenter.attentionWords(state: state, reason: reason) == words, "\(state)")
        }
    }

    @Test func marks_show_only_for_states_that_need_the_user() {
        let marked: [SyncState] = [.held, .failed, .blocked, .rejected]
        for state in [SyncState.synced, .approved, .tracked, .notSent, .inReview, .turnedOff, .held, .failed, .blocked, .rejected] {
            let r = RowPresenter.make(teamsItem(state, reason: state == .held ? "slug_collision" : nil),
                                      managementAllowed: false, teamsMode: true)
            #expect(r.needsAttentionMark == marked.contains(state), "\(state)")
        }
        #expect(!RowPresenter.make(makeItem(name: "x", state: .managed), managementAllowed: true).needsAttentionMark)
    }

    @Test func detail_shows_the_reason_beside_the_chip() {
        let held = DetailPresenter.make(teamsItem(.held, reason: "slug_collision"), managementAllowed: false, teamsMode: true)
        #expect(held.stateText == "Local")
        #expect(held.stateReason == "Copies differ")
        let synced = DetailPresenter.make(teamsItem(.synced), managementAllowed: false, teamsMode: true)
        #expect(synced.stateText == "Portal")
        #expect(synced.stateReason == nil)
    }

    @Test func no_sync_and_unknown_state_give_no_chip() {
        #expect(TeamsStatePresenter.chip(nil) == nil)
        #expect(TeamsStatePresenter.chip(sync(.unknown)) == nil)
    }

    @Test func teams_row_shows_the_chip_as_a_label() {
        let r = RowPresenter.make(teamsItem(.inReview, kind: .mcp, name: "github"), managementAllowed: false,
                                  teamsMode: true)
        #expect(r.stateText == "Local")
        #expect(r.stateControl == .label("Local", .gray, symbol: Theme.Symbol.local))
        let held = RowPresenter.make(teamsItem(.held, reason: "slug_collision"), managementAllowed: false, teamsMode: true)
        #expect(held.stateControl == .label("Local", .gray, symbol: Theme.Symbol.local))
    }

    @Test func turned_off_row_that_offers_turn_on_keeps_its_enable_control() {
        let r = RowPresenter.make(teamsItem(.turnedOff, itemState: .disabled), managementAllowed: false, teamsMode: true)
        // Every Teams row with a known state can also be opened in the portal.
        #expect(r.actions == [.turnOn, .openInPortal])
        #expect(r.stateText == "Local")
        #expect(r.stateControl == .enable)
    }

    @Test func teams_row_without_sync_shows_no_state() {
        let r = RowPresenter.make(makeItem(kind: .mcp, name: "github"), managementAllowed: false, teamsMode: true)
        #expect(r.stateText.isEmpty)
        let unknown = RowPresenter.make(teamsItem(.unknown, kind: .mcp, name: "x"), managementAllowed: false,
                                        teamsMode: true)
        #expect(unknown.stateText.isEmpty)
    }

    @Test func merged_row_shows_the_worst_copy_state() {
        let order: [SyncState] = [.held, .failed, .blocked, .rejected, .inReview, .turnedOff, .notSent, .tracked,
                                  .approved, .synced]
        for i in 0..<order.count - 1 {
            let worse = RowPresenter.make(teamsItem(order[i], reason: "slug_collision", client: "a"),
                                          managementAllowed: false, teamsMode: true)
            let better = RowPresenter.make(teamsItem(order[i + 1], client: "b"), managementAllowed: false, teamsMode: true)
            for pair in [[worse, better], [better, worse]] {
                let merged = RowPresenter.merge(pair)
                #expect(merged.stateText == worse.stateText, "\(order[i]) over \(order[i + 1])")
            }
        }
    }

    @Test func free_mode_rows_are_unchanged() {
        let item = teamsItem(.synced, kind: .skill, itemState: .managed)
        let plain = makeItem(name: "thing", state: .managed)
        let free = RowPresenter.make(item, managementAllowed: true)
        // A free-mode row ignores `sync` entirely: it equals the row of the same item without it, and its
        // state, control and actions are the pre-Teams ones.
        #expect(free == RowPresenter.make(plain, managementAllowed: true))
        #expect(free.sync == nil)
        #expect(free.stateText == "managed · all clients" || free.stateText == Copy.text(.stateManaged))
        #expect(free.stateControl == .disable)
        #expect(free.actions == [.turnOff, .remove, .shareWithTeam])
        let mcp = RowPresenter.make(teamsItem(.approved, kind: .mcp, name: "g"), managementAllowed: true)
        #expect(mcp.stateText == "Teams feature")
    }

    @Test func teams_fixture_rows() throws {
        let inv = try Fixtures.inventory("inventory-teams.json")
        let rows = ResultsSections.rows(inv, managementAllowed: false, teamsMode: true)
        let texts = Dictionary(uniqueKeysWithValues: rows.map { ($0.name, $0.stateText) })
        #expect(texts["github"] == "Local")
        #expect(texts["slack"] == "Portal")
        #expect(texts["mine"] == "Portal")
        #expect(texts["parked"] == "Local")
        #expect(texts["linked"] == "Local")
        #expect(texts["notes"] == "Local")
    }

    @Test func held_detail_says_what_clears_it() {
        let table: [(String?, String)] = [
            ("slug_collision", "Choose the copy to keep."),
            ("secrets_detected", "Remove the secret from the skill, then refresh."),
            ("contains_symlink", "Replace the link with the file itself, then refresh."),
            ("pack_refused", "Replace the link with the file itself, then refresh."),
            ("suspicious", "Open the check's findings below."),
            ("duplicate_slug", "Rename one of the skills, then refresh."),
            ("unreadable", "Check the folder's permissions, then refresh."),
            ("other_reason", "Ask IT about this skill in the portal."), (nil, "Ask IT about this skill in the portal."),
        ]
        for (reason, line) in table {
            let d = DetailPresenter.make(teamsItem(.held, reason: reason), managementAllowed: false, teamsMode: true)
            #expect(d.holdLines == [line], "\(reason ?? "nil")")
        }
    }

    @Test func held_detail_gives_one_line_per_reason_and_none_for_other_states() throws {
        let a = teamsItem(.held, reason: "slug_collision", client: "a")
        let b = teamsItem(.held, reason: "slug_collision", client: "b")
        let c = teamsItem(.held, reason: "secrets_detected", client: "c")
        let d = try #require(DetailPresenter.make(copies: [a, b, c], managementAllowed: false, teamsMode: true))
        #expect(d.holdLines == ["Choose the copy to keep.", "Remove the secret from the skill, then refresh."])
        let synced = DetailPresenter.make(teamsItem(.synced), managementAllowed: false, teamsMode: true)
        #expect(synced.holdLines.isEmpty)
        let free = DetailPresenter.make(a, managementAllowed: false)
        #expect(free.holdLines.isEmpty)
    }

    /// A sync the security check or the server's secret check refused reads
    /// "Couldn't sync"; the detail page says the check refused it.
    @Test func a_refused_sync_says_the_security_check_refused_it() {
        #expect(Copy.text(.syncRefusedByCheck) == "Scenery's security check refused it, so it was not synced.")
        let scan = DetailPresenter.make(teamsItem(.failed, reason: "scan_rejected"), managementAllowed: false,
                                        teamsMode: true)
        #expect(scan.holdLines == ["Scenery's security check refused it, so it was not synced.",
                                   "Ask IT about this skill in the portal."])
        let secret = DetailPresenter.make(teamsItem(.failed, reason: "secrets_detected"), managementAllowed: false,
                                          teamsMode: true)
        #expect(secret.holdLines == ["Scenery's security check refused it, so it was not synced.",
                                     "Remove the secret from the skill, then refresh."])
        #expect(TeamsStatePresenter.reason(sync(.failed, reason: "scan_rejected")) == "Couldn't sync")
        // Any other failure keeps no line.
        let other = DetailPresenter.make(teamsItem(.failed, reason: "upload_failed"), managementAllowed: false,
                                         teamsMode: true)
        #expect(other.holdLines.isEmpty)
    }

    @Test func state_row_is_omitted_in_teams_mode_only_when_there_is_no_state() {
        let withState = DetailPresenter.make(teamsItem(.held, reason: "x"), managementAllowed: false, teamsMode: true)
        #expect(withState.stateRowVisible)
        let none = DetailPresenter.make(makeItem(kind: .mcp, name: "g"), managementAllowed: false, teamsMode: true)
        #expect(!none.stateRowVisible)
        let free = DetailPresenter.make(makeItem(kind: .plugin, name: "p@m", enabled: true), managementAllowed: false)
        #expect(free.stateRowVisible)
    }

    @Test func hold_lines_are_not_offered_when_the_state_is_unreadable() {
        let item = makeItem()
        #expect(DetailPresenter.make(item, managementAllowed: false, teamsMode: true).holdLines.isEmpty)
    }
}

struct PluginOffInTeamsTests {
    private func plugin(enabled: Bool?, state: ItemState) -> InventoryItem {
        let base = makeItem(kind: .plugin, client: "claude-code", name: "p", state: state)
        return InventoryItem(id: base.id, kind: .plugin, client: "claude-code", name: "p", path: base.path,
                             contentHash: nil, state: state, enabled: enabled, marketplace: "m",
                             protected: false, paidOnly: false, check: base.check,
                             sync: ItemSync(state: .tracked, reason: nil, own: false))
    }

    @Test func a_plugin_turned_off_reads_off_in_teams_mode() {
        let off = RowPresenter.make(plugin(enabled: false, state: .disabled), managementAllowed: false, teamsMode: true)
        #expect(off.stateText == "disabled")
        // Scenery turned it off: Enable stays the state button, as in free mode.
        #expect(off.stateControl == .enable)
        let offInClient = RowPresenter.make(plugin(enabled: false, state: .unmanaged), managementAllowed: false,
                                            teamsMode: true)
        #expect(offInClient.stateText == "disabled in Claude Code")
        #expect(offInClient.stateControl == .label("disabled in Claude Code", .gray))
        let on = RowPresenter.make(plugin(enabled: true, state: .unmanaged), managementAllowed: false, teamsMode: true)
        #expect(on.stateText == "Local")
        #expect(on.stateControl == .label("Local", .gray, symbol: Theme.Symbol.local))
    }
}
