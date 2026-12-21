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
            let (notAdded, differ) = teamsMode ? ([], false)
                : addableCopies(group, managementAllowed: managementAllowed, unmanageable: unmanageable)
            let row = RowPresenter.merge(group.map {
                RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed,
                                  unmanageable: unmanageable.contains($0.id), market: market,
                                  teamsMode: teamsMode, syncUnavailable: inventory.syncUnavailable,
                                  notAddedYet: notAdded.contains($0.id), copiesDiffer: differ)
            })
            return mixed.contains(toolKey(group[0])) ? markingCopyDiffers(row) : row
        }
    }

    /// Free mode, one tool's copies: the ids Scenery could add and has not, and whether the skill's copies differ in
    /// content. A skill Scenery already manages leaves out an unmanaged copy with the same content.
    static func addableCopies(_ group: [InventoryItem], managementAllowed: Bool,
                              unmanageable: Set<String>) -> (ids: Set<String>, differ: Bool) {
        var addable = group.filter { isNotAddedYet($0, managementAllowed: managementAllowed, unmanageable: unmanageable) }
        let managed = group.filter { $0.kind == .skill && $0.state == .managed && !$0.protected }
        if !managed.isEmpty {
            addable = differingCopies(group, managed: managed, managementAllowed: managementAllowed,
                                      unmanageable: unmanageable)
        }
        let differ = Set(group.filter { $0.kind == .skill }.compactMap(\.contentHash)).count > 1
        return (Set(addable.map(\.id)), differ)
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

    /// The same, for what the app lists under one kind category (`listed`: every tool `isListed` keeps).
    /// Action needed has its own rows (`ActionNeeded.rows`); this never takes `.needsYou`.
    public static func rows(_ inventory: Inventory, category: SidebarCategory, managementAllowed: Bool,
                            actionsAllowed: Bool = true, unmanageable: Set<String> = [],
                            market: [String: PluginMarketState] = [:], teamsMode: Bool = false) -> [RowPresentation] {
        rows(filtered(visible(inventory), by: category), managementAllowed: managementAllowed,
             actionsAllowed: actionsAllowed, unmanageable: unmanageable, market: market, teamsMode: teamsMode)
    }

    /// What All tools (and the kind rows) list: every tool there is on this Mac, whatever its state (blocked, turned
    /// off, switched off, not added yet). Only the protected items with nothing to show are left out (`isListed`). What waits on the user is also in Action needed.
    public static func listed(_ inventory: Inventory) -> Inventory { visible(inventory) }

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

    /// Every copy of the tool that `id` belongs to (only what `isListed` keeps), sorted by id; empty when it is not listed.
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

    /// What the app lists: a protected item (Anthropic's official marketplace, Codex `openai-*` marketplaces,
    /// Scenery's own entries) is left out of the table, the counts, the detail pages, Action needed and the report,
    /// unless its check has something to say (see `isListed`). The saved scan and the runner still carry them.
    public static func visible(_ inventory: Inventory) -> Inventory {
        Inventory(schema: inventory.schema, runnerVersion: inventory.runnerVersion,
                  scannedAt: inventory.scannedAt, items: inventory.items.filter(isListed),
                  syncUnavailable: inventory.syncUnavailable)
    }

    /// The one rule for protected items. Every unprotected item is listed. A protected one is listed (read-only,
    /// no actions) when its check found something or was cut short (`incomplete`: a file skipped or the cap
    /// reached). It stays hidden when the check found nothing, or was not run by design (`not_checked`, as for
    /// Anthropic's official plugins), or reports a status this app does not know and no findings.
    public static func isListed(_ item: InventoryItem) -> Bool {
        guard item.protected else { return true }
        return !item.check.findings.isEmpty || item.check.status == .findings || item.check.status == .incomplete
    }

    /// The counts line's numbers for what the table lists.
    public static func displayCounts(_ inventory: Inventory) -> Counts {
        counts(listed(inventory))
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
