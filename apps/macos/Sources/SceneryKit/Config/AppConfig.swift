import Foundation

/// Settings that come from one place.
public enum AppConfig {
    public static let defaultRegistry = URL(string: "https://app.scenery.dev")!
    public static let registryDefaultsKey = "SceneryRegistryURL"
    /// The one link the app and the report point at.
    public static let siteURL = URL(string: "https://scenery.dev/?ref=mac_app")!

    /// The registry: the hidden `defaults` override when it is an https URL, else production.
    public static func registry(defaults: UserDefaults = .standard) -> URL {
        registry(override: defaults.string(forKey: registryDefaultsKey))
    }

    public static func registry(override: String?) -> URL {
        guard let override, let url = URL(string: override.trimmingCharacters(in: .whitespacesAndNewlines)),
              url.scheme?.lowercased() == "https", let host = url.host, !host.isEmpty
        else { return defaultRegistry }
        return url
    }

    /// `CFBundleShortVersionString`, or "dev" outside a bundle.
    public static var appVersion: String {
        let v = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String
        return (v?.isEmpty == false ? v : nil) ?? "dev"
    }
}
