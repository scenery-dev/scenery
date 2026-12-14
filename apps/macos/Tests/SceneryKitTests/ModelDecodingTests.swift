import Foundation
import Testing
@testable import SceneryKit

struct ModelDecodingTests {
    @Test func decodes_every_runner_fixture() throws {
        let manifest = try Fixtures.manifest()
        // Grows as the runner records more fixtures; every one is decoded below.
        #expect(manifest.count >= 83)
        for entry in manifest {
            // `market` reports have their own model and tests (MarketDecodingTests).
            if entry.file.hasPrefix("market-") { continue }
            // `doctor` reports are decoded by the runner-controls model's tests.
            if entry.file.hasPrefix("doctor-") { continue }
            // `sync status` and `daemon restart` reports likewise.
            if entry.file.hasPrefix("sync-status-") || entry.file.hasPrefix("restart-") { continue }
            if entry.argv.prefix(2) == ["sync", "attention"] {
                let r = try Fixtures.syncAttention(entry.file)
                #expect(r.signIn != .unknown, "\(entry.file)")
                continue
            }
            if entry.argv.prefix(2) == ["sync", "now"] {
                #expect(!(try Fixtures.syncNow(entry.file)).message.isEmpty, "\(entry.file)")
                #expect((0...1).contains(entry.exit))
                continue
            }
            // `sync compare` has its own report shape.
            if entry.argv.prefix(2) == ["sync", "compare"] {
                #expect((0...2).contains(entry.exit), "\(entry.file)")
                let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data(entry.file))
                #expect(r.schema == 1 && r.command == "sync_compare" && r.result != .unknown, "\(entry.file)")
                #expect((r.result == .compared) == (entry.exit == 0), "\(entry.file)")
                continue
            }
            // `local compare` answers with the same shape, under its own command name.
            if entry.argv.prefix(2) == ["local", "compare"] {
                #expect((0...2).contains(entry.exit), "\(entry.file)")
                let r = try RunnerJSON.decoder().decode(SyncCompareReport.self, from: Fixtures.data(entry.file))
                #expect(r.schema == 1 && r.command == "local_compare" && r.presence == .freeMode, "\(entry.file)")
                #expect((r.result == .compared) == (entry.exit == 0), "\(entry.file)")
                continue
            }
            if entry.argv.prefix(2) == ["sync", "choose"] {
                let r = try Fixtures.report(entry.file)
                #expect(r.schema == 1 && r.command == "sync_choose", "\(entry.file)")
                #expect(r.setAside != nil, "\(entry.file)")
                continue
            }
            // `sign out` reports likewise.
            if entry.file.hasPrefix("sign-out") { continue }
            // `local archive` has its own list shape.
            if entry.argv.prefix(2) == ["local", "archive"] {
                let a = try Fixtures.archive(entry.file)
                #expect(a.schema == 1 && a.command == "archive" && a.presence != .unknown, "\(entry.file)")
                #expect(a.items.allSatisfy { $0.kind != .unknown && !$0.backup.isEmpty }, "\(entry.file)")
                #expect(entry.exit == 0, "\(entry.file)")
                continue
            }
            if entry.argv.first == "inventory" {
                let inv = try Fixtures.inventory(entry.file)
                #expect(inv.schema == 1, "\(entry.file)")
                #expect(!inv.items.isEmpty, "\(entry.file)")
            } else if entry.argv == HandoverCommands.status {
                #expect(try Fixtures.status(entry.file).schema == 1, "\(entry.file)")
                #expect(entry.exit == 0)
            } else if entry.argv == HandoverCommands.removeAgent {
                let r = try Fixtures.removal(entry.file)
                #expect(r.schema == 1 && r.command == "remove_agent", "\(entry.file)")
                #expect((0...2).contains(entry.exit))
            } else {
                let report = try Fixtures.report(entry.file)
                #expect(report.schema == 1, "\(entry.file)")
                // The JSON names a command with an underscore where the argument has a dash (`restore-one`).
                #expect(report.command == entry.argv[1].replacingOccurrences(of: "-", with: "_"), "\(entry.file)")
                #expect(report.results.allSatisfy { $0.result != .unknown }, "\(entry.file)")
            }
        }
    }

    @Test func unmanaged_inventory_fields() throws {
        let inv = try Fixtures.inventory("inventory-unmanaged.json")
        func item(_ id: String) throws -> InventoryItem {
            try #require(inv.items.first { $0.id == id })
        }
        let fetcher = try item("skill:claude-code:fetcher")
        #expect(fetcher.kind == .skill)
        #expect(fetcher.client == "claude-code")
        #expect(fetcher.path == "~/.claude/skills/fetcher")
        #expect(fetcher.state == .unmanaged)
        #expect(fetcher.contentHash != nil)
        #expect(fetcher.check.status == .findings)
        #expect(fetcher.check.worst == .critical)
        #expect(fetcher.check.findings[0].ruleId == "skill.download_and_execute")
        #expect(fetcher.check.findings[0].severity == .critical)
        #expect(fetcher.check.findings[0].location == "SKILL.md:5")
        #expect(fetcher.check.filesChecked == 1)

        let mcp = try item("mcp:claude-code:github")
        #expect(mcp.kind == .mcp)
        #expect(mcp.paidOnly == true)

        let official = try item("plugin:claude-code:github@claude-plugins-official")
        #expect(official.protected == true)
        #expect(official.enabled == nil)
        #expect(official.marketplace == "claude-plugins-official")
        #expect(official.check.status == .notChecked)

        let acme = try item("plugin:claude-code:acme-toolkit@acme")
        #expect(acme.enabled == true)
    }

    @Test func managed_and_disabled_inventory_fields() throws {
        let managed = try Fixtures.inventory("inventory-managed.json")
        let notes = managed.items.filter { $0.name == "notes" && $0.kind == .skill }
        #expect(notes.count == 1)
        #expect(notes.first?.client == "shared")
        #expect(notes.first?.path == "~/.agents/skills/notes")
        #expect(notes.first?.state == .managed)

        let disabled = try Fixtures.inventory("inventory-disabled.json")
        let pdf = try #require(disabled.items.first { $0.id == "skill:shared:pdf-tools" })
        #expect(pdf.state == .disabled)
        #expect(pdf.path == "~/.agents/skills/pdf-tools")
        let acme = try #require(disabled.items.first { $0.id == "plugin:claude-code:acme-toolkit@acme" })
        #expect(acme.state == .disabled, "turned off by Scenery")
        #expect(acme.enabled == false)
        let userOff = try #require(disabled.items.first { $0.id == "plugin:claude-code:user-off@acme" })
        #expect(userOff.state == .unmanaged && userOff.enabled == false, "turned off by the user")
    }

    @Test func conflict_candidates() throws {
        let report = try Fixtures.report("local-manage-conflict.json")
        let conflicts = report.results.filter { $0.result == .conflict }
        #expect(conflicts.count == 2)
        for r in conflicts {
            #expect(r.candidates == ["skill:claude-code:notes", "skill:shared:notes"])
        }
        #expect(report.presence == .none)
        #expect(report.setAside == nil)
    }

    @Test func disable_outcomes() throws {
        let report = try Fixtures.report("local-disable.json")
        #expect(report.results.map(\.result) == [.disabled, .off, .protected, .paidOnly])
        #expect(report.presence == .freeMode)
    }

    @Test func own_skill_turned_off_and_on_under_a_runner() throws {
        let off = try Fixtures.report("local-disable-teams.json")
        #expect(off.presence == .fullRunner)
        #expect(off.results.map(\.result) == [.disabled])
        let on = try Fixtures.report("local-enable-teams.json")
        #expect(on.presence == .fullRunner)
        #expect(on.results.map(\.result) == [.enabled])
    }

    @Test func restore_set_aside() throws {
        let report = try Fixtures.report("local-restore.json")
        #expect(report.setAside == ["~/Scenery-restored/pdf-tools"])
        #expect(report.results.allSatisfy { $0.result == .restored })
        let nothing = try Fixtures.report("local-restore-nothing.json")
        #expect(nothing.presence == .none)
        #expect(nothing.results.isEmpty)
        let refused = try Fixtures.report("local-restore-refused.json")
        #expect(refused.presence == .fullRunner)
        #expect(refused.results.map(\.result) == [.refused])
    }

    @Test func archive_lists_each_removed_tool_with_its_removal_time() throws {
        let a = try Fixtures.archive("local-archive.json")
        #expect(a.presence == .freeMode)
        let notes = try #require(a.items.first)
        #expect(a.items.count == 1)
        #expect(notes.id == "skill:shared:notes" && notes.kind == .skill && notes.name == "notes")
        #expect(notes.backup.hasPrefix("~/"))
        #expect(notes.removedDate == RunnerJSON.parseDate("2026-12-02T14:02:00Z"))
        #expect(try Fixtures.archive("local-archive-empty.json").items.isEmpty)
        // A removal the runner has no time for.
        let json = #"{"schema": 1, "command": "archive", "presence": "full_runner", "items": [{"id": "skill:shared:x", "kind": "skill", "name": "x", "removed_at": null, "backup": "~/b"}]}"#
        let none = try RunnerJSON.decoder().decode(LocalArchiveReport.self, from: Data(json.utf8))
        #expect(none.items.first?.removedDate == nil && none.presence == .fullRunner)
    }

    @Test func restore_one_outcomes() throws {
        let done = try Fixtures.report("local-restore-one.json")
        #expect(done.command == "restore_one" && done.results.map(\.result) == [.restored])
        let taken = try Fixtures.report("local-restore-one-name-taken.json")
        #expect(taken.results.map(\.result) == [.nameTaken])
        #expect(try Fixtures.entry("local-restore-one-name-taken.json").exit == 3)
    }

    @Test func unknown_values_decode_as_unknown() throws {
        let json = """
        {"schema": 1, "runner_version": "9.9.9", "scanned_at": "2026-12-03T02:03:39Z", "items": [
          {"id": "agent:x:y", "kind": "agent", "client": "x", "name": "y", "path": "~/y",
           "content_hash": null, "state": "quarantined", "enabled": null, "marketplace": null,
           "protected": false, "paid_only": false,
           "check": {"ruleset_version": "2", "status": "new_status", "worst": "medium",
                     "findings": [{"rule_id": "r", "severity": "medium", "message": "m", "location": "l"}],
                     "files_checked": 0, "files_skipped": 0}}]}
        """
        let inv = try RunnerJSON.decoder().decode(Inventory.self, from: Data(json.utf8))
        let item = try #require(inv.items.first)
        #expect(item.kind == .unknown)
        #expect(item.state == .unknown)
        #expect(item.check.status == .unknown)
        #expect(item.check.worst == .unknown)
        #expect(item.check.findings[0].severity == .unknown)

        let report = """
        {"schema": 1, "command": "manage", "presence": "cloud",
         "results": [{"id": "a", "result": "teleported", "message": "m", "candidates": []}]}
        """
        let r = try RunnerJSON.decoder().decode(LocalReport.self, from: Data(report.utf8))
        #expect(r.presence == .unknown)
        #expect(r.results[0].result == .unknown)
    }

    @Test func scanned_date_parses_six_fraction_digits() throws {
        func inventory(_ at: String) -> Inventory {
            Inventory(schema: 1, runnerVersion: "x", scannedAt: at, items: [])
        }
        let precise = try #require(inventory("2026-12-03T02:03:39.283261Z").scannedDate)
        let whole = try #require(inventory("2026-12-03T02:03:39Z").scannedDate)
        #expect(abs(precise.timeIntervalSince(whole) - 0.283261) < 0.0001)
        #expect(inventory("yesterday").scannedDate == nil)
        let fixture = try Fixtures.inventory("inventory-unmanaged.json")
        #expect(fixture.scannedDate != nil)
    }
}
