import Foundation
import Testing
@testable import SceneryKit

struct ScanStoreTests {
    private func snapshot(_ file: String = "inventory-unmanaged.json") throws -> InventorySnapshot {
        InventorySnapshot(inventory: try Fixtures.inventory(file), raw: try Fixtures.data(file))
    }

    @Test func save_then_load_round_trips_raw_bytes() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let store = ScanStore(folder: folder)
        let snap = try snapshot()
        let saved = try store.save(snap)
        #expect(saved.snapshot == snap)
        #expect(try Data(contentsOf: saved.fileURL) == snap.raw)
        #expect(saved.fileURL.lastPathComponent == "last-inventory.json")
        let loaded = try #require(ScanStore(folder: folder).load())
        #expect(loaded == saved)
        #expect(loaded.snapshot.raw == snap.raw)
    }

    @Test func missing_file_is_nil() {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        #expect(ScanStore(folder: folder).load() == nil)
    }

    @Test func corrupt_saved_scan_is_ignored() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let store = ScanStore(folder: folder)
        let saved = try store.save(try snapshot())
        let raw = try Data(contentsOf: saved.fileURL)
        try raw.prefix(raw.count / 2).write(to: saved.fileURL)
        #expect(store.load() == nil)

        let v2 = String(decoding: raw, as: UTF8.self).replacingOccurrences(of: "\"schema\": 1", with: "\"schema\": 2")
        #expect(v2 != String(decoding: raw, as: UTF8.self))
        try Data(v2.utf8).write(to: saved.fileURL)
        #expect(store.load() == nil)

        try Data().write(to: saved.fileURL)
        #expect(store.load() == nil)
    }

    @Test func save_is_atomic() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let store = ScanStore(folder: folder)
        _ = try store.save(try snapshot("inventory-unmanaged.json"))
        _ = try store.save(try snapshot("inventory-managed.json"))
        let names = try FileManager.default.contentsOfDirectory(atPath: folder.url.path)
        #expect(names == ["last-inventory.json"])
        #expect(try Data(contentsOf: folder.url.appendingPathComponent("last-inventory.json"))
            == (try Fixtures.data("inventory-managed.json")))
    }

    @Test func folder_is_created_only_on_save() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        _ = ScanStore(folder: folder).load()
        _ = AppStateStore(folder: folder).load()
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
        _ = try ScanStore(folder: folder).save(try snapshot())
        #expect(FileManager.default.fileExists(atPath: folder.url.path))
    }

    @Test func saved_files_are_owner_only() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let saved = try ScanStore(folder: folder).save(try snapshot())
        let attrs = try FileManager.default.attributesOfItem(atPath: saved.fileURL.path)
        #expect((attrs[.posixPermissions] as? Int ?? 0) & 0o077 == 0)
        let dir = try FileManager.default.attributesOfItem(atPath: folder.url.path)
        #expect((dir[.posixPermissions] as? Int ?? 0) & 0o077 == 0)
    }

    @Test func delete_removes_scan_and_state() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let scans = ScanStore(folder: folder)
        let state = AppStateStore(folder: folder)
        _ = try scans.save(try snapshot())
        var s = AppState()
        s.acceptedFailing = ["skill:shared:fetcher": "abc"]
        try state.save(s)
        #expect(state.load() == s)
        try scans.delete()
        try state.delete()
        #expect(scans.load() == nil)
        #expect(state.load() == AppState())
        // deleting what is not there is fine, and the emptied folder goes too
        try scans.delete()
        try state.delete()
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
    }

    @Test func app_state_defaults_and_corrupt_file() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        let state = AppStateStore(folder: folder)
        #expect(state.load() == AppState(schema: 1, acceptedFailing: [:]))
        try state.save(AppState())
        try Data("not json".utf8).write(to: folder.url.appendingPathComponent("app-state.json"))
        #expect(state.load() == AppState())
    }

    @Test func old_state_file_with_the_question_key_still_decodes() throws {
        let folder = tempFolder()
        defer { cleanUp(folder) }
        try FileManager.default.createDirectory(at: folder.url, withIntermediateDirectories: true)
        try Data(#"{"schema":1,"questionAnswered":true}"#.utf8)
            .write(to: folder.url.appendingPathComponent("app-state.json"))
        #expect(AppStateStore(folder: folder).load() == AppState())
        try Data(#"{"schema":1,"questionAnswered":true,"acceptedFailing":{"a":"b"}}"#.utf8)
            .write(to: folder.url.appendingPathComponent("app-state.json"))
        #expect(AppStateStore(folder: folder).load().acceptedFailing == ["a": "b"])
    }

    @Test func standard_folder_is_under_application_support() {
        let url = AppFolder.standard().url
        #expect(url.lastPathComponent == "dev.scenery.mac")
        #expect(url.deletingLastPathComponent().lastPathComponent == "Application Support")
    }
}
