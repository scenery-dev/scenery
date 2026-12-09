import Foundation
import Testing
@testable import SceneryKit

struct AboutInfoTests {
    @Test func app_version_with_commit() {
        let info: [String: Any] = ["CFBundleShortVersionString": "2.8.3", "SceneryBuildCommit": "ed8f083"]
        #expect(AboutInfo.appVersion(info: info) == "2.8.3 (ed8f083)")
    }

    @Test func app_version_without_commit_is_version_alone() {
        #expect(AboutInfo.appVersion(info: ["CFBundleShortVersionString": "2.8.3"]) == "2.8.3")
        #expect(AboutInfo.appVersion(info: ["CFBundleShortVersionString": "2.8.3", "SceneryBuildCommit": ""]) == "2.8.3")
        #expect(AboutInfo.appVersion(info: ["CFBundleShortVersionString": "2.8.3", "SceneryBuildCommit": "  "]) == "2.8.3")
    }

    @Test func app_version_missing_is_dev() {
        #expect(AboutInfo.appVersion(info: nil) == "dev")
        #expect(AboutInfo.appVersion(info: [:]) == "dev")
        #expect(AboutInfo.appVersion(info: ["CFBundleShortVersionString": ""]) == "dev")
    }

    @Test func runner_version_parses_output() {
        #expect(AboutInfo.runnerVersion(fromOutput: "scenery 2.8.3\n") == "2.8.3")
        #expect(AboutInfo.runnerVersion(fromOutput: "scenery 2.8.3-rc.1") == "2.8.3-rc.1")
    }

    @Test func runner_version_rejects_other_output() {
        #expect(AboutInfo.runnerVersion(fromOutput: "") == nil)
        #expect(AboutInfo.runnerVersion(fromOutput: "scenery") == nil)
        #expect(AboutInfo.runnerVersion(fromOutput: "other 1.0") == nil)
        #expect(AboutInfo.runnerVersion(fromOutput: "error: nope\nscenery 1.0") == nil)
    }

    @Test func process_client_runs_version_flag() async {
        let helper = URL(fileURLWithPath: "/Applications/Scenery.app/Contents/MacOS/scenery")
        let exec = FakeExecutor(stdout: Data("scenery 2.8.3\n".utf8))
        let client = ProcessRunnerClient(helper: helper, registry: AppConfig.defaultRegistry, executor: exec,
                                         baseEnvironment: ["HOME": "/Users/someone"])
        #expect(await client.runnerVersion() == "2.8.3")
        #expect(exec.calls.map(\.arguments) == [["--version"]])
    }

    @Test func process_client_failure_is_nil() async {
        let helper = URL(fileURLWithPath: "/x/scenery")
        let bad = FakeExecutor(exitCode: 1, stdout: Data("scenery 2.8.3\n".utf8))
        let c1 = ProcessRunnerClient(helper: helper, registry: AppConfig.defaultRegistry, executor: bad, baseEnvironment: [:])
        #expect(await c1.runnerVersion() == nil)
        let throwing = FakeExecutor(reply: { throw RunnerError.launchFailed("no") })
        let c2 = ProcessRunnerClient(helper: helper, registry: AppConfig.defaultRegistry, executor: throwing, baseEnvironment: [:])
        #expect(await c2.runnerVersion() == nil)
    }
}
