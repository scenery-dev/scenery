import Foundation
import Testing
@testable import SceneryKit

private let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
private let registry = URL(string: "https://app.scenery.dev")!

private func client(_ executor: FakeExecutor) -> ProcessRunnerClient {
    ProcessRunnerClient(helper: helper, registry: registry, executor: executor, baseEnvironment: [:])
}

struct SyncStateTests {
    @Test func teams_inventory_decodes_sync_per_item() throws {
        let inv = try Fixtures.inventory("inventory-teams.json")
        #expect(inv.syncUnavailable == false)
        let synced = try #require(inv.items.first { $0.id == "skill:shared:mine" })
        #expect(synced.sync?.state == .synced && synced.sync?.own == true)
        #expect(synced.sync?.skillId == "sk-mine")
        // A catalog skill and an MCP server IT enabled for this device are synced, not the user's own.
        let catalog = try #require(inv.items.first { $0.id == "skill:shared:catalog" })
        #expect(catalog.sync?.state == .synced && catalog.sync?.own == false)
        let mcp = try #require(inv.items.first { $0.id == "mcp:shared:linear" })
        #expect(mcp.kind == .mcp && mcp.client == "shared" && !mcp.protected && mcp.sync?.state == .synced)
        let held = try #require(inv.items.first { $0.sync?.state == .held })
        #expect(held.sync?.reason == "slug_collision")
        #expect(held.sync?.own == false)
        let review = try #require(inv.items.first { $0.sync?.discoveryId == "d-pl" })
        #expect(review.sync?.state == .inReview)
        let rq = try #require(inv.items.first { $0.sync?.requestId == "rq-gh" })
        #expect(rq.sync?.discoveryId == "d-gh")
        let off = try #require(inv.items.first { $0.sync?.state == .turnedOff })
        #expect(off.sync?.own == false)
        #expect(off.state == .disabled)
    }

    @Test func inventory_without_sync_still_decodes() throws {
        for entry in try Fixtures.manifest() where entry.argv.first == "inventory" {
            let inv = try Fixtures.inventory(entry.file)
            #expect(inv.syncUnavailable == false, "\(entry.file)")
            if entry.file != "inventory-teams.json" {
                #expect(inv.items.allSatisfy { $0.sync == nil }, "\(entry.file)")
            }
        }
    }

    @Test func sync_unavailable_flag_decodes() throws {
        var object = try #require(JSONSerialization.jsonObject(with: Fixtures.data("inventory-managed.json")) as? [String: Any])
        object["sync_unavailable"] = true
        let data = try JSONSerialization.data(withJSONObject: object)
        let inv = try RunnerJSON.decoder().decode(Inventory.self, from: data)
        #expect(inv.syncUnavailable)
        #expect(InventorySnapshot(inventory: inv, raw: data).inventory.syncUnavailable)
    }

    @Test func unknown_sync_state_decodes_as_unknown() throws {
        let json = Data(#"{"state": "brand_new", "own": false}"#.utf8)
        let sync = try RunnerJSON.decoder().decode(ItemSync.self, from: json)
        #expect(sync.state == .unknown)
        #expect(sync.reason == nil)
    }

    @Test func sign_in_decodes_for_every_status_fixture() throws {
        #expect(try Fixtures.status("status-user-agent-signed-in.json").signIn == .ok)
        #expect(try Fixtures.status("status-user-agent-not-signed-in.json").signIn == SignInState.none)
        #expect(try Fixtures.status("status-user-agent-sign-in-unreadable.json").signIn == .unreadable)
        #expect(try Fixtures.status("status-user-agent-sign-in-locked.json").signIn == .locked)
    }

    @Test func missing_sign_in_is_nil_and_unknown_is_unknown() throws {
        var object = try #require(JSONSerialization.jsonObject(with: Fixtures.data("status-user-agent-signed-in.json")) as? [String: Any])
        object["sign_in"] = "something_new"
        let unknown = try RunnerJSON.decoder().decode(RunnerStatus.self, from: JSONSerialization.data(withJSONObject: object))
        #expect(unknown.signIn == .unknown)
        object.removeValue(forKey: "sign_in")
        let older = try RunnerJSON.decoder().decode(RunnerStatus.self, from: JSONSerialization.data(withJSONObject: object))
        #expect(older.signIn == nil)
    }

    @Test func attention_fixture_decodes() throws {
        let r = try Fixtures.syncAttention("sync-attention.json")
        #expect(r.signIn == .ok)
        #expect(r.lastSync == nil)
        #expect(r.skipped == nil)
        // The runner's contract may add items (a blocked MCP server); these three are always there.
        let notes = try #require(r.items.first { $0.id == "skill:claude-code:notes" })
        #expect(notes.state == .held && notes.reason == "slug_collision")
        let parked = try #require(r.items.first { $0.id == "skill:shared:parked" })
        #expect(parked.state == .turnedOff && parked.reason == nil)
        #expect(r.items.allSatisfy { $0.state != .unknown && $0.kind != .unknown })
    }

    @Test func choose_fixtures_decode_with_kept_and_set_aside() throws {
        let done = try Fixtures.syncChoose("sync-choose.json")
        #expect(done.exitCode == 0)
        #expect(done.report.command == "sync_choose")
        #expect(done.report.results.map(\.result) == [.kept, .setAside])
        #expect(done.report.setAside == ["~/Library/Application Support/Scenery/restore-backups/TS/adopted/notes"])
        let refused = try Fixtures.syncChoose("sync-choose-refused.json")
        #expect(refused.exitCode == 2)
        #expect(refused.report.results.map(\.result) == [.refused])
        #expect(refused.report.setAside == [])
    }

    @Test func local_teams_fixtures_decode() throws {
        #expect(try Fixtures.report("local-disable-teams.json").schema == 1)
        #expect(try Fixtures.report("local-enable-teams.json").schema == 1)
    }

    @Test func sync_attention_argv_and_result() async throws {
        let exec = try FakeExecutor(fixture: "sync-attention.json")
        let r = try await client(exec).syncAttention()
        #expect(exec.calls.first?.arguments == ["sync", "attention", "--json"])
        #expect(r == (try Fixtures.syncAttention("sync-attention.json")))
    }

    @Test func sync_now_accepts_exit_0_and_1() async throws {
        let exec = try FakeExecutor(fixture: "sync-now-not-running.json")
        let r = try await client(exec).syncNow()
        #expect(exec.calls.first?.arguments == ["sync", "now", "--json"])
        #expect(r.started == false)
        #expect(r.message == "The Scenery runner is not running.")
        let started = FakeExecutor(exitCode: 0, stdout: Data(#"{"schema":1,"command":"sync_now","started":true,"message":"ok"}"#.utf8), stderr: "")
        #expect(try await client(started).syncNow().started)
    }

    @Test func choose_copy_argv_and_exit_codes() async throws {
        for file in ["sync-choose.json", "sync-choose-refused.json"] {
            let exec = try FakeExecutor(fixture: file)
            let r = try await client(exec).chooseCopy(keep: "skill:shared:notes")
            #expect(exec.calls.first?.arguments == ["sync", "choose", "--keep", "skill:shared:notes", "--json"])
            #expect(r.exitCode == (try Fixtures.entry(file).exit), "\(file)")
        }
    }
}
