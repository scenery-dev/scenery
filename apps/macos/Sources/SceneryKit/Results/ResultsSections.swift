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
        let mixed = teamsMode ? [] : mixedCopyKeys(inventory.items, managementAllowed: managementAllowed,
                                                   unmanageable: unmanageable)
        return groups(inventory.items).map { group in
            let row = RowPresenter.merge(group.map {
                RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                                  unmanageable: unmanageable.contains($0.id), market: market,
                                  teamsMode: teamsMode, syncUnavailable: inventory.syncUnavailable)
            })
            return mixed.contains(toolKey(group[0])) ? markingCopyDiffers(row) : row
        }
    }

    /// A row whose tool has a managed copy and a different unmanaged one: warning mark, with the reason as its tooltip.
    static func markingCopyDiffers(_ row: RowPresentation) -> RowPresentation {
        guard !row.mark.isAlert else { return row }
        var out = row
        out.mark = .warning
        out.markHelp = RowMark.help(.warning, reason: Copy.text(.actionWhyCopyDiffers))
        return out
    }

    /// Free mode: the skills with at least one managed copy and at least one unmanaged copy whose content differs
    /// (or is unknown). An unmanaged copy with the same content hash as a managed one is no problem.
    static func mixedCopyKeys(_ items: [InventoryItem], managementAllowed: Bool,
                              unmanageable: Set<String>) -> Set<String> {
        var keys = Set<String>()
        for (key, group) in Dictionary(grouping: items.filter { $0.kind == .skill && !$0.protected }, by: toolKey) {
            let managed = group.filter { $0.state == .managed }
            guard !managed.isEmpty else { continue }
            if !differingCopies(group, managed: managed, managementAllowed: managementAllowed,
                                unmanageable: unmanageable).isEmpty { keys.insert(key) }
        }
        return keys
    }

    /// The not-added copies of a skill that has managed copies and differ from every one of them.
    static func differingCopies(_ group: [InventoryItem], managed: [InventoryItem], managementAllowed: Bool,
                                unmanageable: Set<String>) -> [InventoryItem] {
        let hashes = Set(managed.compactMap(\.contentHash))
        return group.filter {
            isNotAddedYet($0, managementAllowed: managementAllowed, unmanageable: unmanageable)
                && !($0.contentHash.map(hashes.contains) ?? false)
        }
    }

    /// The same, for what the app lists under one kind category (`listed`: protected, blocked, not-added and
    /// switched-off items left out). Action needed has its own rows (`ActionNeeded.rows`).
    public static func rows(_ inventory: Inventory, category: SidebarCategory, managementAllowed: Bool,
                            actionsAllowed: Bool = true, unmanageable: Set<String> = [],
                            market: [String: PluginMarketState] = [:], teamsMode: Bool = false,
                            attention: [SyncAttentionItem] = []) -> [RowPresentation] {
        let source = category == .needsYou
            ? visible(inventory)
            : listed(inventory, teamsMode: teamsMode, managementAllowed: managementAllowed, unmanageable: unmanageable)
        let out = rows(filtered(source, by: category, attention: attention), managementAllowed: managementAllowed,
                       actionsAllowed: actionsAllowed, unmanageable: unmanageable, market: market, teamsMode: teamsMode)
        guard !teamsMode, category != .needsYou else { return out }
        // The unmanaged copy is left out of the list, but its managed twin still shows that the copies differ.
        let mixed = mixedCopyKeys(visible(inventory).items, managementAllowed: managementAllowed,
                                  unmanageable: unmanageable)
        guard !mixed.isEmpty else { return out }
        let byID = Dictionary(inventory.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return out.map { row in
            row.ids.first.flatMap { byID[$0] }.map { mixed.contains(toolKey($0)) } == true ? markingCopyDiffers(row) : row
        }
    }

    /// What All tools (and the kind rows) list: every tool there is on. Left out besides the protected items:
    /// - Teams mode: a tool IT blocked (it is only in Action needed);
    /// - free mode: a skill Scenery has not added yet (its copies differ, or it was found since the last Refresh;
    ///   it waits in Action needed), unless the runner cannot manage its folder (then it is listed, without Remove);
    /// - a tool turned off earlier (it waits in Action needed, where its page offers Turn on and Remove);
    /// - a plugin switched off in the client's own settings (a Scenery-installed one waits in Action needed with a
    ///   warning; any other is the user's choice and shows again when on).
    public static func listed(_ inventory: Inventory, teamsMode: Bool, managementAllowed: Bool,
                              unmanageable: Set<String> = []) -> Inventory {
        let v = visible(inventory)
        return Inventory(schema: v.schema, runnerVersion: v.runnerVersion, scannedAt: v.scannedAt,
                         items: v.items.filter { !isHidden($0, teamsMode: teamsMode, syncKnown: !v.syncUnavailable,
                                                           managementAllowed: managementAllowed,
                                                           unmanageable: unmanageable) },
                         syncUnavailable: v.syncUnavailable)
    }

    static func isHidden(_ item: InventoryItem, teamsMode: Bool, syncKnown: Bool, managementAllowed: Bool,
                         unmanageable: Set<String>) -> Bool {
        if isTurnedOff(item) || item.kind == .plugin && item.enabled == false && item.state != .disabled { return true }
        if teamsMode { return syncKnown && item.sync?.state == .blocked }
        return isNotAddedYet(item, managementAllowed: managementAllowed, unmanageable: unmanageable)
    }

    /// Turned off earlier, by Scenery's runner (the app never turns anything off).
    static func isTurnedOff(_ item: InventoryItem) -> Bool {
        item.state == .disabled || item.sync?.state == .turnedOff
    }

    /// A plugin Scenery installed (`client == "shared"`) that is switched off in Claude Code: it is in Action needed.
    static func isSwitchedOffSceneryPlugin(_ item: InventoryItem) -> Bool {
        item.kind == .plugin && item.client == "shared" && item.enabled == false && item.state != .disabled
    }

    /// A plugin Scenery did not install, switched off in its client: the user's choice, listed nowhere while it is off.
    static func isSwitchedOffByUser(_ item: InventoryItem) -> Bool {
        item.kind == .plugin && item.client != "shared" && item.enabled == false && item.state != .disabled
    }

    /// Free mode: a skill Scenery could add and has not (Action needed offers Add to Scenery or Choose a copy).
    static func isNotAddedYet(_ item: InventoryItem, managementAllowed: Bool, unmanageable: Set<String>) -> Bool {
        managementAllowed && item.kind == .skill && item.state == .unmanaged && !item.protected
            && !unmanageable.contains(item.id)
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
    public static func displayCounts(_ inventory: Inventory, teamsMode: Bool = false, managementAllowed: Bool = false,
                                     unmanageable: Set<String> = []) -> Counts {
        counts(listed(inventory, teamsMode: teamsMode, managementAllowed: managementAllowed, unmanageable: unmanageable))
    }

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
