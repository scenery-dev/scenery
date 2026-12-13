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

public enum ResultsSections {
    /// One row per tool: copies of a skill (same name) found in several clients,
    /// an MCP server of the same name, a plugin of the same name and marketplace
    /// merge into one row. Rows sort by kind (skill, plugin, MCP server), then
    /// name (case-insensitive), so a single-kind category is just by name.
    public static func rows(_ inventory: Inventory, managementAllowed: Bool, actionsAllowed: Bool = true,
                            unmanageable: Set<String> = [], market: [String: PluginMarketState] = [:],
                            teamsMode: Bool = false) -> [RowPresentation] {
        groups(inventory.items).map { group in
            RowPresenter.merge(group.map {
                RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                                  unmanageable: unmanageable.contains($0.id), market: market,
                                  teamsMode: teamsMode, syncUnavailable: inventory.syncUnavailable)
            })
        }
    }

    /// The same, for what the app lists (protected items left out) under one sidebar category.
    public static func rows(_ inventory: Inventory, category: SidebarCategory, managementAllowed: Bool,
                            actionsAllowed: Bool = true, unmanageable: Set<String> = [],
                            market: [String: PluginMarketState] = [:], teamsMode: Bool = false,
                            attention: [SyncAttentionItem] = []) -> [RowPresentation] {
        rows(filtered(visible(inventory), by: category, attention: attention), managementAllowed: managementAllowed,
             actionsAllowed: actionsAllowed, unmanageable: unmanageable, market: market, teamsMode: teamsMode)
    }

    /// The items grouped into tools, each group sorted by id, the groups in row order.
    static func groups(_ items: [InventoryItem]) -> [[InventoryItem]] {
        let byTool = Dictionary(grouping: items, by: toolKey)
        return byTool.values.map { $0.sorted { $0.id < $1.id } }.sorted { a, b in
            let (x, y) = (a[0], b[0])
            if rank(x.kind) != rank(y.kind) { return rank(x.kind) < rank(y.kind) }
            let c = x.name.localizedCaseInsensitiveCompare(y.name)
            return c == .orderedSame ? x.id < y.id : c == .orderedAscending
        }
    }

    /// What makes two copies one tool.
    static func toolKey(_ item: InventoryItem) -> String {
        [item.kind.rawValue, item.name, item.marketplace ?? ""].joined(separator: "\u{1F}")
    }

    /// Every copy of the tool that `id` belongs to (protected items left out), sorted by id; empty when it is not listed.
    public static func copies(of id: String, in inventory: Inventory) -> [InventoryItem] {
        let items = visible(inventory).items
        guard let item = items.first(where: { $0.id == id }) else { return [] }
        return items.filter { toolKey($0) == toolKey(item) }.sorted { $0.id < $1.id }
    }

    /// How many tools (rows) `ids` stand for.
    public static func toolCount(_ ids: [String], in inventory: Inventory) -> Int {
        let byId = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return Set(ids.map { byId[$0].map(toolKey) ?? $0 }).count
    }

    /// Counts of tools (merged rows) per kind; `clients` counts distinct clients.
    public static func counts(_ inventory: Inventory) -> Counts {
        func n(_ kind: ItemKind) -> Int { Set(inventory.items.filter { $0.kind == kind }.map(toolKey)).count }
        return Counts(skills: n(.skill), plugins: n(.plugin), mcpServers: n(.mcp),
                      clients: Set(inventory.items.map(\.client)).count)
    }

    /// What the app lists: Anthropic's official and built-in items and
    /// Scenery's own entries (`protected`) are left out of the table, the
    /// counts, the detail pages and the report. The saved scan and the runner still carry them.
    public static func visible(_ inventory: Inventory) -> Inventory {
        Inventory(schema: inventory.schema, runnerVersion: inventory.runnerVersion,
                  scannedAt: inventory.scannedAt, items: inventory.items.filter { !$0.protected },
                  syncUnavailable: inventory.syncUnavailable)
    }

    /// The counts line's numbers for what the table lists.
    public static func displayCounts(_ inventory: Inventory) -> Counts { counts(visible(inventory)) }

    public static func clientTitle(_ client: String) -> String {
        if client == "shared" { return Copy.text(.clientShared) }
        // The scanner's own id for VS Code.
        if client == "vscode" { return ClientID.vsCode.title }
        if let id = ClientID(rawValue: client), id != .unknown { return id.title }
        return client
    }

    static func rank(_ kind: ItemKind) -> Int {
        switch kind {
        case .skill: return 0
        case .plugin: return 1
        case .mcp: return 2
        case .unknown: return 3
        }
    }
}
