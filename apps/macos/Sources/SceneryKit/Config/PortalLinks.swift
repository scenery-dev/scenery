import Foundation

/// A page of the portal the app links to without an item (the Status and Settings buttons, and the
/// links under the list in Teams mode).
public enum PortalPage: Equatable {
    case home, catalog, requestMcp, shareSkills
    /// The user's own skills (where a skill removed from this Mac can be added again).
    case mySkills
    /// My Devices with the pairing steps open: where a pairing code is issued (`/portal/devices?pair=1`).
    case pairDevice
}

/// Where the portal pages are. The app never shows portal state; it only links to it.
/// Every URL is built from a validated registry origin and fixed path segments; an id from the runner
/// is percent-encoded into ONE segment and can never add a segment, a query or a fragment.
public enum PortalLinks {
    /// The registry a status names, when it is an https `scenery.dev` origin; else production.
    public static func registry(from status: String?) -> URL { AppConfig.registry(override: status) }

    public static func url(for page: PortalPage, registry: URL) -> URL {
        switch page {
        case .home: return home(registry: registry)
        case .catalog: return catalog(registry: registry)
        case .requestMcp: return requestMcp(registry: registry)
        case .shareSkills: return shareSkills(registry: registry)
        case .mySkills: return mySkills(registry: registry)
        case .pairDevice: return build(registry, ["portal", "devices"], query: "pair=1")
        }
    }

    public static func home(registry: URL) -> URL { build(registry, ["portal", "home"]) }
    public static func catalog(registry: URL) -> URL { build(registry, ["portal", "skills"]) }
    public static func requestMcp(registry: URL) -> URL { build(registry, ["portal", "mcp", "submit"]) }
    public static func shareSkills(registry: URL) -> URL { importedSkills(registry) }
    public static func mySkills(registry: URL) -> URL { build(registry, ["portal", "skills", "mine"]) }

    /// The item's own portal page: a skill by its server id, an MCP server by its catalog id, a plugin by its
    /// slug. An item the portal has no page for yet (no id) opens the matching list: the user's own skills, the
    /// imported servers, the imported plugins.
    public static func url(for item: InventoryItem, registry: URL) -> URL {
        switch item.kind {
        case .skill:
            if let id = item.sync?.skillId, let segment = safeSegment(id) {
                return build(registry, ["portal", "browse"], encodedTail: segment)
            }
            return importedSkills(registry)
        case .mcp:
            if let id = item.portalId, let segment = safeSegment(id) {
                return build(registry, ["portal", "mcp"], encodedTail: segment)
            }
            return build(registry, ["portal", "mcp", "imported"])
        case .plugin:
            if let id = item.portalId, let segment = safeSegment(id) {
                return build(registry, ["portal", "plugins"], encodedTail: segment)
            }
            return build(registry, ["portal", "imported"])
        case .unknown: return home(registry: registry)
        }
    }

    private static func importedSkills(_ registry: URL) -> URL {
        build(registry, ["portal", "skills", "mine"], query: "source=imported")
    }

    /// An id is used as a path segment only when it cannot be read as a dot segment (browsers and servers
    /// fold `.` and `..`, also written `%2e`). Anything else is encoded, so `/`, `?`, `#` and `%` stay inside it.
    static func safeSegment(_ id: String) -> String? {
        guard !id.isEmpty, id.contains(where: { $0 != "." }) else { return nil }
        // An id that already looks like an escaped dot segment is treated like one.
        if id.lowercased().replacingOccurrences(of: "%2e", with: ".").allSatisfy({ $0 == "." }) { return nil }
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        return id.addingPercentEncoding(withAllowedCharacters: allowed)
    }

    private static func build(_ registry: URL, _ segments: [String], encodedTail: String? = nil,
                              query: String? = nil) -> URL {
        var parts = URLComponents()
        parts.scheme = registry.scheme
        parts.host = registry.host
        parts.percentEncodedPath = "/" + (segments + (encodedTail.map { [$0] } ?? [])).joined(separator: "/")
        parts.percentEncodedQuery = query
        return parts.url ?? AppConfig.defaultRegistry
    }
}
