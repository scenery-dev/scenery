import Foundation

/// What a sidebar row shows.
public enum SidebarTarget: Hashable {
    case category(SidebarCategory)
    case marketplace
    case repository(String)
    case settings
}

/// The sidebar's rows on the results screen. Held by the model, never saved.
public enum SidebarCategory: CaseIterable, Equatable, Hashable {
    case all, skills, plugins, mcp

    /// The row label.
    public var title: String {
        switch self {
        case .all: return Copy.text(.sidebarAll)
        case .skills: return Copy.text(.sidebarSkills)
        case .plugins: return Copy.text(.sidebarPlugins)
        case .mcp: return Copy.text(.sidebarMcp)
        }
    }

    /// Whether an item of this kind belongs to the category. `.all` takes every kind.
    public func includes(_ kind: ItemKind) -> Bool {
        switch self {
        case .all: return true
        case .skills: return kind == .skill
        case .plugins: return kind == .plugin
        case .mcp: return kind == .mcp
        }
    }
}

extension ResultsSections {
    /// The inventory narrowed to one category. `.all` returns it unchanged.
    public static func filtered(_ inventory: Inventory, by category: SidebarCategory) -> Inventory {
        guard category != .all else { return inventory }
        return Inventory(schema: inventory.schema, runnerVersion: inventory.runnerVersion,
                         scannedAt: inventory.scannedAt,
                         items: inventory.items.filter { category.includes($0.kind) },
                         syncUnavailable: inventory.syncUnavailable)
    }

    /// The count beside each sidebar row; `.all` is every listed item (protected ones are not listed).
    public static func categoryCounts(_ full: Inventory) -> [SidebarCategory: Int] {
        let inventory = visible(full)
        return Dictionary(uniqueKeysWithValues: SidebarCategory.allCases.map { category in
            (category, groups(filtered(inventory, by: category).items).count)
        })
    }
}
