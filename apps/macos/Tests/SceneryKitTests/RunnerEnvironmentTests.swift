import Foundation
import Testing
@testable import SceneryKit

struct RunnerEnvironmentTests {
    private let registry = URL(string: "https://dev.scenery.dev")!
    private let ssh = ["SSH_CLIENT": "10.0.0.2 5000 22", "SSH_CONNECTION": "10.0.0.2 5000 10.0.0.9 22",
                       "SSH_TTY": "/dev/ttys001"]

    @Test func ssh_variables_never_reach_the_runner() {
        let env = RunnerEnvironment.forRunner(base: ssh.merging(["HOME": "/Users/ada", "SSH_AUTH_SOCK": "/x"]) { a, _ in a },
                                              registry: registry)
        for name in ["SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY"] { #expect(env[name] == nil, "\(name)") }
        #expect(env["HOME"] == "/Users/ada")
        #expect(env["SSH_AUTH_SOCK"] == "/x", "only the three that mark a headless login go")
        #expect(env["SCENERY_REGISTRY_URL"] == "https://dev.scenery.dev")
    }

    /// What each client really hands the helper: the executor sees the environment.
    @Test func both_clients_use_it() async throws {
        let exec = FakeExecutor(exitCode: 0, stdout: Data("{}".utf8))
        let handover = HandoverRunner(helper: URL(fileURLWithPath: "/h"), registry: registry, executor: exec,
                                      baseEnvironment: ssh)
        _ = try await handover.run(["status"], timeout: 5)
        let client = ProcessRunnerClient(helper: URL(fileURLWithPath: "/h"), registry: registry, executor: exec,
                                         baseEnvironment: ssh)
        _ = try? await client.inventory()
        #expect(exec.calls.count == 2)
        for call in exec.calls {
            #expect(call.environment["SSH_CLIENT"] == nil && call.environment["SSH_CONNECTION"] == nil
                    && call.environment["SSH_TTY"] == nil)
            #expect(call.environment["SCENERY_REGISTRY_URL"] == "https://dev.scenery.dev")
        }
    }
}
