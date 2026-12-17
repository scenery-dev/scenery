import Foundation
import Testing
@testable import SceneryKit

private func item(_ file: String, _ id: String) throws -> InventoryItem {
    try #require(try Fixtures.inventory(file).items.first { $0.id == id })
}

private func row(_ file: String, _ id: String, allowed: Bool = true) throws -> RowPresentation {
    RowPresenter.make(try item(file, id), managementAllowed: allowed)
}

struct RowPresentationTests {
    @Test func kind_labels() throws {
        #expect(try row("inventory-unmanaged.json", "skill:claude-code:notes").kindLabel == "Skill")
        #expect(try row("inventory-unmanaged.json", "plugin:claude-code:acme-toolkit@acme").kindLabel == "Plugin")
        #expect(try row("inventory-unmanaged.json", "mcp:claude-code:github").kindLabel == "MCP server")
    }

    @Test func fetcher_shows_critical_finding() throws {
        let r = try row("inventory-unmanaged.json", "skill:claude-code:fetcher")
        #expect(r.checkText == "⚑ critical: downloads content and pipes it to a shell or interpreter")
        #expect(r.checkTone == .critical)
    }

    @Test func more_findings_are_counted() {
        let r = RowPresenter.make(
            makeItem(status: .findings, worst: .high,
                     findings: [makeFinding("first", severity: .high), makeFinding("b", severity: .high), makeFinding("c", severity: .high)]),
            managementAllowed: true)
        #expect(r.checkText == "⚑ high: first (+2 more)")
        #expect(r.checkTone == .warning)
    }

    @Test func check_statuses() throws {
        let ok = try row("inventory-unmanaged.json", "skill:claude-code:notes")
        #expect(ok.checkText == "Basic check: no known indicators")
        #expect(ok.checkTone == .neutral)
        #expect(ok.verdict == .none)
        let notChecked = try row("inventory-unmanaged.json", "plugin:claude-code:github@claude-plugins-official")
        #expect(notChecked.checkText == "Not checked")
        #expect(notChecked.checkTone == .muted)
        let incomplete = RowPresenter.make(makeItem(status: .incomplete), managementAllowed: true)
        #expect(incomplete.checkText == "Not fully checked")
        #expect(incomplete.checkTone == .muted)
        let unknown = RowPresenter.make(makeItem(status: .unknown), managementAllowed: true)
        #expect(unknown.checkText == "Not checked")
        #expect(unknown.checkTone == .muted)
    }

    @Test func unmanaged_skill_actions() throws {
        let r = try row("inventory-unmanaged.json", "skill:claude-code:notes")
        #expect(r.actions == [.manage])
        #expect(r.stateText == "")
    }

    @Test func managed_skill_actions() throws {
        let r = try row("inventory-managed.json", "skill:shared:notes")
        #expect(r.actions == [.remove, .shareWithTeam])
        #expect(r.stateText == "In Scenery")
    }

    @Test func disabled_skill_actions() throws {
        let r = try row("inventory-disabled.json", "skill:shared:pdf-tools")
        #expect(r.actions == [.turnOn, .remove])
        #expect(r.stateText == "Off")
    }

    @Test func plugin_on_offers_remove_in_free_mode() throws {
        let r = try row("inventory-unmanaged.json", "plugin:claude-code:acme-toolkit@acme")
        #expect(r.actions == [.remove] && r.removable)
        #expect(r.stateText == "On")
    }

    @Test func plugin_turned_off_in_settings_has_no_turn_on() throws {
        let r = try row("inventory-disabled.json", "plugin:claude-code:user-off@acme")
        #expect(r.actions == [.remove])
        #expect(r.stateText == "Off in Claude Code")
    }

    @Test func plugin_scenery_turned_off_shows_turn_on() {
        let r = RowPresenter.make(
            makeItem(kind: .plugin, name: "p@m", state: .disabled, enabled: false), managementAllowed: true)
        #expect(r.actions == [.turnOn, .remove])
        #expect(r.stateText == "Off")
    }

    @Test func plugin_with_unknown_enabled_state() {
        let r = RowPresenter.make(makeItem(kind: .plugin, enabled: nil), managementAllowed: true)
        #expect(r.stateText == "")
        #expect(r.actions == [.remove])
    }

    @Test func official_plugin_is_left_alone() throws {
        let r = try row("inventory-unmanaged.json", "plugin:claude-code:github@claude-plugins-official")
        #expect(r.actions.isEmpty)
        #expect(r.stateText == "built in · left alone")
    }

    @Test func other_clients_plugins_are_listed_only() {
        let on = RowPresenter.make(makeItem(kind: .plugin, client: "cursor", enabled: true), managementAllowed: true)
        #expect(on.actions.isEmpty)
        #expect(on.stateText == "On · listed only")
        let unknown = RowPresenter.make(makeItem(kind: .plugin, client: "cursor", enabled: nil), managementAllowed: true)
        #expect(unknown.stateText == "listed only")
    }

    @Test func mcp_row_is_teams_feature_only() throws {
        let r = try row("inventory-unmanaged.json", "mcp:claude-code:github")
        #expect(r.actions == [.teamsFeature])
        #expect(r.stateText == "Teams feature")
    }

    /// On Teams the user already has MCP: no lock, no label, nothing to upgrade to.
    @Test func mcp_and_paid_only_rows_have_no_teams_feature_in_teams_mode() throws {
        let mcp = RowPresenter.make(try item("inventory-unmanaged.json", "mcp:claude-code:github"),
                                    managementAllowed: false, teamsMode: true)
        #expect(mcp.actions.isEmpty)
        #expect(mcp.stateText.isEmpty)
        #expect(mcp.menuActions == [.details])
        let paid = RowPresenter.make(makeItem(kind: .skill, paidOnly: true), managementAllowed: false, teamsMode: true)
        #expect(!paid.actions.contains(.teamsFeature) && paid.stateText != "Teams feature")
    }

    @Test func free_mode_mcp_row_keeps_the_teams_lock() throws {
        let mcp = RowPresenter.make(try item("inventory-unmanaged.json", "mcp:claude-code:github"),
                                    managementAllowed: true, teamsMode: false)
        #expect(mcp.actions == [.teamsFeature])
        #expect(mcp.stateText == "Teams feature")
    }

    /// Under a full runner: no skill Manage, Turn off or Remove; Turn on
    /// (the runner's `enable`) and plugin on/off stay.
    @Test func skill_management_hidden_when_not_allowed() throws {
        for (file, id) in [
            ("inventory-unmanaged.json", "skill:claude-code:notes"),
            ("inventory-managed.json", "skill:shared:notes"),
        ] {
            #expect(try row(file, id, allowed: false).actions.isEmpty, "\(id)")
        }
        #expect(try row("inventory-disabled.json", "skill:shared:pdf-tools", allowed: false).actions == [.turnOn])
        // Free mode removes a Claude Code plugin; under a full runner it is left alone.
        #expect(try row("inventory-unmanaged.json", "plugin:claude-code:acme-toolkit@acme", allowed: false).actions
            .isEmpty)
        #expect(try row("inventory-unmanaged.json", "plugin:claude-code:acme-toolkit@acme", allowed: true).actions
            == [.remove])
        #expect(try row("inventory-unmanaged.json", "mcp:claude-code:github", allowed: false).actions == [.teamsFeature])
    }

    @Test func protected_skill_has_no_actions() {
        let r = RowPresenter.make(makeItem(isProtected: true), managementAllowed: true)
        #expect(r.actions.isEmpty)
    }

    @Test func row_identity_and_path() throws {
        let r = try row("inventory-unmanaged.json", "skill:claude-code:notes")
        #expect(r.id == "skill:claude-code:notes")
        #expect(r.name == "notes")
        #expect(r.path == "~/.claude/skills/notes")
    }

    @Test func never_says_safe_or_clean() throws {
        let banned = try NSRegularExpression(
            pattern: #"(?i)\b(safe|safely|safety|clean|secure|secured|secures|guarantee[sd]?)\b"#)
        for file in ["inventory-unmanaged.json", "inventory-managed.json", "inventory-disabled.json"] {
            for item in try Fixtures.inventory(file).items {
                let r = RowPresenter.make(item, managementAllowed: true)
                for text in [r.checkText, r.stateText, r.kindLabel] {
                    let range = NSRange(text.startIndex..., in: text)
                    #expect(banned.firstMatch(in: text, range: range) == nil, "\(item.id): \(text)")
                }
            }
        }
    }

    @Test func incomplete_with_findings_still_shows_them() {
        let r = RowPresenter.make(
            makeItem(status: .incomplete, worst: .critical,
                     findings: [makeFinding("minor", severity: .high), makeFinding("bad pipe")]),
            managementAllowed: true)
        #expect(r.checkText == "⚑ critical: bad pipe (+1 more) · not fully checked")
        #expect(r.checkTone == .critical)
    }

    @Test func scenerys_own_mcp_entry_is_left_alone_without_upsell() {
        let r = RowPresenter.make(makeItem(kind: .mcp, isProtected: true, paidOnly: true), managementAllowed: true)
        #expect(r.stateText == "built in · left alone")
        #expect(r.actions.isEmpty)
    }
}
