import Foundation
import Testing
@testable import SceneryKit

struct HelperLocatorTests {
    private func tempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func makeHelper(in bundle: URL, executable: Bool = true) throws -> URL {
        let macos = bundle.appendingPathComponent("Contents/MacOS")
        try FileManager.default.createDirectory(at: macos, withIntermediateDirectories: true)
        let helper = macos.appendingPathComponent("scenery")
        try Data("#!/bin/sh\n".utf8).write(to: helper)
        try FileManager.default.setAttributes(
            [.posixPermissions: executable ? 0o755 : 0o644], ofItemAtPath: helper.path)
        return helper
    }

    @Test func bundle_helper_wins() throws {
        let root = try tempDir()
        defer { try? FileManager.default.removeItem(at: root) }
        let bundle = root.appendingPathComponent("Scenery.app")
        let helper = try makeHelper(in: bundle)
        let env = ["SCENERY_APP_HELPER": "/usr/local/bin/scenery"]
        #expect(HelperLocator.resolve(bundleURL: bundle, environment: env)?.path == helper.path)
        // A bundle-less build (swift run) with a helper in place also uses it.
        let plain = root.appendingPathComponent("debug")
        let plainHelper = try makeHelper(in: plain)
        #expect(HelperLocator.resolve(bundleURL: plain, environment: env)?.path == plainHelper.path)
    }

    @Test func env_override_only_outside_a_bundle() throws {
        let root = try tempDir()
        defer { try? FileManager.default.removeItem(at: root) }
        let env = ["SCENERY_APP_HELPER": "/opt/dev/scenery"]
        let bundle = root.appendingPathComponent("Scenery.app")
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        #expect(HelperLocator.resolve(bundleURL: bundle, environment: env) == nil)
        let debug = root.appendingPathComponent(".build/debug")
        #expect(HelperLocator.resolve(bundleURL: debug, environment: env)?.path == "/opt/dev/scenery")
    }

    @Test func missing_is_nil() throws {
        let root = try tempDir()
        defer { try? FileManager.default.removeItem(at: root) }
        #expect(HelperLocator.resolve(bundleURL: root, environment: [:]) == nil)
        #expect(HelperLocator.resolve(bundleURL: root, environment: ["SCENERY_APP_HELPER": ""]) == nil)
        // A helper that is not executable is not used.
        let bundle = root.appendingPathComponent("Scenery.app")
        _ = try makeHelper(in: bundle, executable: false)
        #expect(HelperLocator.resolve(bundleURL: bundle, environment: [:]) == nil)
    }
}
