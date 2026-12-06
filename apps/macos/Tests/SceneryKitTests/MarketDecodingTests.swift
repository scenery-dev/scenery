import Foundation
import Testing
@testable import SceneryKit

struct MarketDecodingTests {
    @Test func every_market_fixture_decodes() throws {
        let entries = try Fixtures.manifest().filter { $0.file.hasPrefix("market-") }
        #expect(entries.count == 23)
        for entry in entries {
            let result = try Fixtures.market(entry.file)
            #expect(result.report.schema == 1, "\(entry.file)")
            #expect(result.report.command == entry.argv[1], "\(entry.file)")
            #expect(result.exitCode == entry.exit, "\(entry.file)")
        }
    }

    @Test func add_fixture_fields() throws {
        let report = try Fixtures.market("market-add.json").report
        #expect(report.presence == .none)
        #expect(report.results[0].result == .added)
        #expect(report.results[0].id == "scenery-fixtures/market-demo")
        let source = try #require(report.sources.first)
        #expect(source.skillsFound == 3 && source.pluginsFound == 2 && !source.truncated)
        let plugin = try #require(source.items.first { $0.kind == "plugin" && $0.name == "writing" })
        #expect(plugin.state == .available && plugin.reason == nil && plugin.contentHash != nil)
        #expect(plugin.contents?.commands == 1 && plugin.contents?.skills == 1)
        #expect(plugin.skills == ["market:scenery-fixtures/market-demo:skill:plugins/writing/skills/proofread"])
        let external = try #require(source.items.compactMap(\.external).first)
        #expect(external.repo == "someone/elsewhere" && external.url == nil)
        let fetcher = try #require(source.items.first { $0.name == "fetcher" })
        #expect(fetcher.check.status == .findings && fetcher.installName == "fetcher")
    }

    @Test func installed_info_and_findings_result() throws {
        let installed = try Fixtures.market("market-install.json").report
        let info = try #require(installed.sources[0].items.first { $0.name == "proofread" }?.installed)
        #expect(info.inventoryId == "skill:shared:proofread" && !info.acceptedFindings && info.state == "managed")
        let findings = try Fixtures.market("market-install-findings.json")
        #expect(findings.exitCode == 3)
        #expect(findings.report.results[0].result == .hasFindings)
        #expect(findings.report.results[0].findings[0].ruleId == "skill.download_and_execute")
        let refused = try Fixtures.market("market-refused.json").report
        #expect(refused.presence == .fullRunner && refused.results[0].result == .refused && refused.sources.isEmpty)
        #expect(try Fixtures.market("market-install-name-taken.json").report.results[0].result == .nameTaken)
        #expect(try Fixtures.market("market-update.json").report.results[0].result == .updated)
        #expect(try Fixtures.market("market-add-not-found.json").report.results[0].result == .repoNotFound)
    }

    @Test func inventory_market_has_source() throws {
        let inv = try Fixtures.inventory("inventory-market.json")
        let item = try #require(inv.items.first { $0.id == "skill:shared:proofread" })
        #expect(item.source?.repo == "scenery-fixtures/market-demo")
        #expect(item.source?.origin == "local_market")
        #expect(item.source?.commit == "0123456789abcdef0123456789abcdef01234567")
        let plain = try Fixtures.inventory("inventory-managed.json")
        #expect(plain.items.allSatisfy { $0.source == nil })
    }

    @Test func accepted_findings_come_with_the_hash_they_apply_to() throws {
        let inv = try Fixtures.inventory("inventory-market.json")
        let fetcher = try #require(inv.items.first { $0.id == "skill:shared:fetcher" })
        #expect(fetcher.source?.acceptedFindings == true)
        #expect(fetcher.source?.acceptedContentHash != nil)
        #expect(fetcher.source?.acceptedContentHash == fetcher.contentHash)
        let proofread = try #require(inv.items.first { $0.id == "skill:shared:proofread" })
        #expect(proofread.source?.acceptedFindings == false)
        #expect(proofread.source?.acceptedContentHash == nil)
    }

    @Test func detail_has_a_source_line_for_market_skills() throws {
        let inv = try Fixtures.inventory("inventory-market.json")
        let item = try #require(inv.items.first { $0.id == "skill:shared:proofread" })
        let d = DetailPresenter.make(item, managementAllowed: true)
        #expect(d.sourceLine == "Installed from scenery-fixtures/market-demo (0123456)")
        #expect(DetailPresenter.make(makeItem(), managementAllowed: true).sourceLine == nil)
    }

    @Test func unknown_state_and_outcome_decode_as_unknown() throws {
        let json = """
        {"schema": 1, "command": "list", "presence": "free_mode",
         "results": [{"id": "x", "result": "teleported", "message": "m", "inventory_id": null, "content_hash": null, "findings": []}],
         "sources": [{"id": "a/b", "url": "u", "commit": "c", "fetched_at": "t", "truncated": false,
           "skills_found": 1, "plugins_found": 0, "warnings": [], "items": [
           {"id": "i", "kind": "agent", "name": "n", "description": null, "path": "p", "install_name": null,
            "plugins": [], "content_hash": null,
            "check": {"ruleset_version": "1", "status": "not_checked", "worst": null, "findings": [], "files_checked": 0, "files_skipped": 0},
            "state": "frozen", "reason": "brand_new_reason", "source_kind": null, "external": null, "contents": null,
            "skills": [], "mcp_servers": [], "installed": null}]}]}
        """
        let r = try RunnerJSON.decoder().decode(MarketReport.self, from: Data(json.utf8))
        #expect(r.results[0].result == .unknown)
        #expect(r.sources[0].items[0].state == .unknown)
        #expect(r.sources[0].items[0].reason == "brand_new_reason")
    }
}
