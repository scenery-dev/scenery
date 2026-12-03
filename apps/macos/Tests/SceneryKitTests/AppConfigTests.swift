import Foundation
import Testing
@testable import SceneryKit

struct AppConfigTests {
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

    @Test func unset_defaults_key_is_prod() {
        // Reads only: a key nobody set.
        #expect(AppConfig.registry(defaults: .standard) == AppConfig.defaultRegistry
            || UserDefaults.standard.string(forKey: AppConfig.registryDefaultsKey) != nil)
    }

    @Test func app_version_is_never_empty() {
        #expect(!AppConfig.appVersion.isEmpty)
    }
}
