import Foundation
@testable import SceneryKit

/// Answers the hand-over commands like the real runner does for `home`,
/// with the JSON generated from the real binary:
/// - `status --json`: `status-user-agent-not-signed-in.json` while the
///   per-user agent plist exists, else `status-none.json`;
/// - `daemon install`: `other` decides; on exit 0 the plist is written;
/// - `daemon uninstall --json`: `other` decides the exit code; on 0 the plist
///   is removed and `remove-agent-removed.json` (or `remove-agent-nothing.json`
///   with no plist) is printed; on 1 a failed removal whose plist is already
///   gone (`removed: false`, `presence: free_mode`, as when `launchctl
///   bootout` fails after the file was deleted); on 2 `remove-agent-refused.json`.
/// Everything else goes to `other`.
func runnerAnswering(home: URL, _ other: @escaping ScriptedExecutor.Reply) -> ScriptedExecutor.Reply {
    let plist = home.appendingPathComponent("Library/LaunchAgents/dev.scenery.agent.plist")
    let exists = { FileManager.default.fileExists(atPath: plist.path) }
    return { args in
        switch args {
        case HandoverCommands.status:
            let file = exists() ? "status-user-agent-not-signed-in.json" : "status-none.json"
            return CommandOutput(exitCode: 0, terminatedBySignal: false, stdout: try Fixtures.data(file), stderr: Data())
        case HandoverCommands.installAgent:
            let out = try await other(args)
            if !out.terminatedBySignal && out.exitCode == 0 {
                try FileManager.default.createDirectory(at: plist.deletingLastPathComponent(),
                                                        withIntermediateDirectories: true)
                try Data("<plist/>".utf8).write(to: plist)
            }
            return out
        case HandoverCommands.removeAgent:
            let out = try await other(args)
            if out.exitCode == 0 {
                let had = exists()
                try? FileManager.default.removeItem(at: plist)
                let file = had ? "remove-agent-removed.json" : "remove-agent-nothing.json"
                return CommandOutput(exitCode: 0, terminatedBySignal: false, stdout: try Fixtures.data(file), stderr: Data())
            }
            if out.exitCode == 2 {
                return CommandOutput(exitCode: 2, terminatedBySignal: false,
                                     stdout: try Fixtures.data("remove-agent-refused.json"), stderr: Data())
            }
            try? FileManager.default.removeItem(at: plist)
            return CommandOutput(exitCode: 1, terminatedBySignal: false, stdout: Data(failedRemovalJSON.utf8), stderr: Data())
        default:
            return try await other(args)
        }
    }
}

/// `daemon uninstall --json` exit 1 after the plist was deleted but the job
/// could not be booted out: presence already reads `free_mode`.
let failedRemovalJSON = #"{"schema":1,"command":"remove_agent","removed":false,"presence":"free_mode","message":"Could not remove Scenery's background agent: failed to bootout LaunchAgent (daemon may still be running)."}"#
