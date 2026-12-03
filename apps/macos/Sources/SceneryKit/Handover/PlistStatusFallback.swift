import Foundation

/// The launch fallback when `scenery status --json` is slow or fails: which
/// agent plists and whether the runner's `state.db` exist (nothing is
/// opened, read or run). Only `presence` and `installKind` are known, so the
/// answer has `detailsKnown == false` and claims nothing about sign-in.
public struct PlistStatusFallback: RunnerStatusSource {
    private let home: URL
    private let systemPlist: URL

    public init(home: URL, systemPlist: URL = URL(fileURLWithPath: "/Library/LaunchAgents/dev.scenery.agent.plist")) {
        self.home = home
        self.systemPlist = systemPlist
    }

    private func exists(_ relative: String) -> Bool {
        FileManager.default.fileExists(atPath: home.appendingPathComponent(relative).path)
    }

    private var installKind: InstallKind? {
        if FileManager.default.fileExists(atPath: systemPlist.path) { return .pkg }
        if exists("Library/LaunchAgents/sh.brew.scenery.plist") || exists("Library/LaunchAgents/homebrew.mxcl.scenery.plist") {
            return .brew
        }
        if exists("Library/LaunchAgents/com.scenery.agent.plist") { return .userAgent }
        return nil
    }

    private var presence: Presence {
        if installKind != nil { return .fullRunner }
        return exists("Library/Application Support/Scenery/state.db") ? .freeMode : .none
    }

    public func status() async throws -> RunnerStatus {
        RunnerStatus(schema: 1, presence: presence, signedIn: false, user: nil, org: nil, registry: nil,
                     daemonRunning: false, installKind: installKind, mdmManaged: false,
                     managed: ManagedCounts(skills: 0, plugins: 0, mcp: 0), lastSync: nil, backupLocation: nil,
                     detailsKnown: false)
    }
}
