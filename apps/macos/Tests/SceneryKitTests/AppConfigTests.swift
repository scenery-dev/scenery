import Foundation
import Testing
@testable import SceneryKit

@Suite(.serialized) struct AppConfigTests {
    @Test func default_is_prod() {
        #expect(AppConfig.registry(override: nil).absoluteString == "https://app.scenery.dev")
        #expect(AppConfig.defaultRegistry.absoluteString == "https://app.scenery.dev")
        #expect(AppConfig.registryDefaultsKey == "SceneryRegistryURL")
    }

    @Test func https_override_is_used() {
        #expect(AppConfig.registry(override: "https://dev.scenery.dev").absoluteString == "https://dev.scenery.dev")
    }

    @Test func non_https_override_falls_back() {
        #expect(AppConfig.registry(override: "http://dev.scenery.dev") == AppConfig.defaultRegistry)
        #expect(AppConfig.registry(override: "garbage") == AppConfig.defaultRegistry)
        #expect(AppConfig.registry(override: "https://") == AppConfig.defaultRegistry)
        #expect(AppConfig.registry(override: "") == AppConfig.defaultRegistry)
    }

    @Test func lookalike_hosts_are_rejected() {
        for bad in ["https://evilscenery.dev", "https://scenery.dev@evil.com", "https://scenery.dev:8443",
                    "https://dev.scenery.dev/path", "https://dev.scenery.dev/?x=1", "https://dev.scenery.dev#f",
                    "https://scenery.dev.evil.com", "https://dev.scenery.dev@evil.com"] {
            #expect(AppConfig.validRegistry(bad) == nil, "\(bad)")
            #expect(AppConfig.registry(override: bad) == AppConfig.defaultRegistry, "\(bad)")
        }
        #expect(AppConfig.validRegistry("https://dev.scenery.dev/")?.absoluteString == "https://dev.scenery.dev")
    }

    @Test func defaults_key_is_read() {
        // In-memory registration domain: nothing is written to disk.
        let d = UserDefaults.standard
        defer { d.setVolatileDomain([:], forName: UserDefaults.registrationDomain) }
        d.setVolatileDomain([:], forName: UserDefaults.registrationDomain)
        #expect(AppConfig.registry(defaults: d) == AppConfig.defaultRegistry)
        d.register(defaults: [AppConfig.registryDefaultsKey: "https://dev.scenery.dev"])
        #expect(AppConfig.registry(defaults: d).absoluteString == "https://dev.scenery.dev")
        d.setVolatileDomain([AppConfig.registryDefaultsKey: "http://dev.scenery.dev"], forName: UserDefaults.registrationDomain)
        #expect(AppConfig.registry(defaults: d) == AppConfig.defaultRegistry)
    }

    @Test func app_version_is_never_empty() {
        #expect(!AppConfig.appVersion.isEmpty)
    }
}
