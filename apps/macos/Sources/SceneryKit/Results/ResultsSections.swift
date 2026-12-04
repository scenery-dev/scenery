import Foundation

public struct Counts: Equatable {
    public let skills: Int
    public let plugins: Int
    public let mcpServers: Int
    public let clients: Int

    public init(skills: Int, plugins: Int, mcpServers: Int, clients: Int) {
        self.skills = skills
        self.plugins = plugins
        self.mcpServers = mcpServers
        self.clients = clients
    }
}

public struct ClientSection: Equatable, Identifiable {
    public let id: String
    public let title: String
    public let rows: [RowPresentation]
}

public enum ResultsSections {
    /// One section per client: `shared` first, then by title. Rows sort by
    /// kind (skill, plugin, MCP server), then name.
    public static func make(_ inventory: Inventory, managementAllowed: Bool, actionsAllowed: Bool = true) -> [ClientSection] {
        let byClient = Dictionary(grouping: inventory.items, by: \.client)
        let sections = byClient.map { client, items in
            ClientSection(
                id: client, title: clientTitle(client),
                rows: items.sorted(by: order).map { RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed) })
        }
        return sections.sorted { a, b in
            if (a.id == "shared") != (b.id == "shared") { return a.id == "shared" }
            let c = a.title.localizedCaseInsensitiveCompare(b.title)
            return c == .orderedSame ? a.id < b.id : c == .orderedAscending
        }
    }

    public static func counts(_ inventory: Inventory) -> Counts {
        Counts(
            skills: inventory.items.filter { $0.kind == .skill }.count,
            plugins: inventory.items.filter { $0.kind == .plugin }.count,
            mcpServers: inventory.items.filter { $0.kind == .mcp }.count,
            clients: Set(inventory.items.map(\.client)).count)
    }

    /// What the app lists: Anthropic's official and built-in items and
    /// Scenery's own entries (`protected`) are left out of the table, the
    /// counts, the detail pages and the report. The saved scan and the runner still carry them.
    public static func visible(_ inventory: Inventory) -> Inventory {
        Inventory(schema: inventory.schema, runnerVersion: inventory.runnerVersion,
                  scannedAt: inventory.scannedAt, items: inventory.items.filter { !$0.protected })
    }

    /// The counts line's numbers for what the table lists.
    public static func displayCounts(_ inventory: Inventory) -> Counts { counts(visible(inventory)) }

    public static func clientTitle(_ client: String) -> String {
        switch client {
        case "shared": return Copy.text(.clientShared)
        case "claude-code": return "Claude Code"
        case "cursor": return "Cursor"
        case "codex": return "Codex"
        case "gemini-cli": return "Gemini CLI"
        case "windsurf": return "Windsurf"
        case "vscode": return "VS Code"
        default: return client
        }
    }

    private static func rank(_ kind: ItemKind) -> Int {
        switch kind {
        case .skill: return 0
        case .plugin: return 1
        case .mcp: return 2
        case .unknown: return 3
        }
    }

    private static func order(_ a: InventoryItem, _ b: InventoryItem) -> Bool {
        if rank(a.kind) != rank(b.kind) { return rank(a.kind) < rank(b.kind) }
        let c = a.name.localizedCaseInsensitiveCompare(b.name)
        return c == .orderedSame ? a.id < b.id : c == .orderedAscending
    }
}
