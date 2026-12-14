import Foundation

/// What a sidebar row shows.
public enum SidebarTarget: Hashable {
    case category(SidebarCategory)
    case marketplace
    case repository(String)
}

/// The sidebar's rows on the results screen. Held by the model, never saved.
public enum SidebarCategory: CaseIterable, Equatable, Hashable {
    case all, skills, plugins, mcp
    /// Action needed (both modes): the tools that need the user (`ActionNeeded`). Not a kind, so not one of
    /// `allCases`; its row is always shown, under All tools.
    case needsYou
    /// The Archive (both modes): what was removed from this Mac and can be added back (`scenery local archive`).
    /// Not a kind and has no count; its row sits under Action needed. Loaded when the page is opened.
    case archive

    /// The kind rows (each has a count from the scan); `.needsYou` and `.archive` have their own rows.
    public static var allCases: [SidebarCategory] { [.all, .skills, .plugins, .mcp] }

    /// The row label.
    public var title: String {
        switch self {
        case .all: return Copy.text(.sidebarAll)
        case .skills: return Copy.text(.sidebarSkills)
        case .plugins: return Copy.text(.sidebarPlugins)
        case .mcp: return Copy.text(.sidebarMcp)
        case .needsYou: return Copy.text(.sidebarNeedsYou)
        case .archive: return Copy.text(.sidebarArchive)
        }
    }

    /// Whether an item of this kind belongs to the category. `.all` takes every kind.
    public func includes(_ kind: ItemKind) -> Bool {
        switch self {
        case .all, .needsYou: return true
        case .archive: return false
        case .skills: return kind == .skill
        case .plugins: return kind == .plugin
        case .mcp: return kind == .mcp
        }
    }
}

extension ResultsSections {
    /// The inventory narrowed to one category. `.all` returns it unchanged.
    public static func filtered(_ inventory: Inventory, by category: SidebarCategory,
                                attention: [SyncAttentionItem] = []) -> Inventory {
        guard category != .all else { return inventory }
        if category == .needsYou { return NeedsYou.filtered(inventory, attention: attention) }
        return Inventory(schema: inventory.schema, runnerVersion: inventory.runnerVersion,
                         scannedAt: inventory.scannedAt,
                         items: inventory.items.filter { category.includes($0.kind) },
                         syncUnavailable: inventory.syncUnavailable)
    }

    /// The count beside each kind row: the tools listed under it (`listed`).
    public static func categoryCounts(_ full: Inventory, teamsMode: Bool = false, managementAllowed: Bool = false,
                                      unmanageable: Set<String> = []) -> [SidebarCategory: Int] {
        let inventory = listed(full, teamsMode: teamsMode, managementAllowed: managementAllowed, unmanageable: unmanageable)
        return Dictionary(uniqueKeysWithValues: SidebarCategory.allCases.map { category in
            (category, groups(filtered(inventory, by: category).items).count)
        })
    }
}
