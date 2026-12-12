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

    /// Only an https origin on `scenery.dev` or a subdomain of it: no
    /// user info, port, query or fragment, and no path beyond "/".
    /// Anything else is production.
    public static func registry(override: String?) -> URL { validRegistry(override) ?? defaultRegistry }

    /// The override as a registry origin, or nil when it is not one (no fallback). Used where signing in
    /// to the wrong server would be worse than doing nothing.
    public static func validRegistry(_ override: String?) -> URL? {
        guard let override,
              let parts = URLComponents(string: override.trimmingCharacters(in: .whitespacesAndNewlines)),
              parts.scheme == "https", let host = parts.host?.lowercased(),
              host == "scenery.dev" || host.hasSuffix(".scenery.dev"),
              host.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "." || $0 == "-") }),
              !host.contains(".."),
              parts.user == nil, parts.password == nil, parts.port == nil,
              parts.query == nil, parts.fragment == nil, parts.path.isEmpty || parts.path == "/",
              let url = URL(string: "https://\(host)")
        else { return nil }
        return url
    }

    /// `CFBundleShortVersionString`, or "dev" outside a bundle.
    public static var appVersion: String {
        let v = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String
        return (v?.isEmpty == false ? v : nil) ?? "dev"
    }
}
