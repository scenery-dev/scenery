import Foundation

/// One row of the sidebar's source list.
public enum SidebarItem: Equatable, Hashable {
    case category(SidebarCategory)
    case sectionHeader(String)
    case repository(id: String)
    case addRepository
    case separator

    /// Rows the arrow keys and clicks can land on: everything but headers and separators.
    public var isSelectable: Bool {
        switch self {
        case .sectionHeader, .separator: return false
        default: return true
        }
    }
}

/// What the sidebar lists, in order, and the words and counts beside each row.
public enum SidebarItems {
    /// All tools, Action needed, Skills, MCP servers, Plugins, a separator, Archive. In free mode with the
    /// Marketplace visible: the "Marketplace" header, one row per repository, and "Add repository…".
    public static func items(teamsMode: Bool, marketplaceVisible: Bool, repositories: [MarketSource]) -> [SidebarItem] {
        var items: [SidebarItem] = [
            .category(.all), .category(.needsYou), .category(.skills), .category(.mcp), .category(.plugins),
            .separator, .category(.archive),
        ]
        if !teamsMode && marketplaceVisible {
            items.append(.sectionHeader(Copy.text(.sidebarMarketplace)))
            items += repositories.map { .repository(id: $0.id) }
            items.append(.addRepository)
        }
        return items
    }

    public static func title(_ item: SidebarItem) -> String {
        switch item {
        case .category(let category): return category.title
        case .sectionHeader(let title): return title
        case .repository(let id): return shortRepositoryName(id)
        case .addRepository: return Copy.text(.addRepository)
        case .separator: return ""
        }
    }

    /// "scenery-fixtures/market-demo" -> "market-demo".
    public static func shortRepositoryName(_ id: String) -> String {
        id.split(separator: "/").last.map(String.init) ?? id
    }

    /// The number at the row's end; nil for no number. Action needed shows none at 0, the Archive none ever.
    public static func count(_ item: SidebarItem, categoryCounts: [SidebarCategory: Int], needsYouCount: Int,
                             repositories: [MarketSource]) -> Int? {
        switch item {
        case .category(.needsYou): return needsYouCount > 0 ? needsYouCount : nil
        case .category(.archive): return nil
        case .category(let category): return categoryCounts[category] ?? 0
        case .repository(let id):
            return repositories.first { $0.id == id }.map { CatalogPresenter.rows($0).count }
        case .sectionHeader, .addRepository, .separator: return nil
        }
    }

    /// The symbol in front of the row; nil for headers and separators.
    public static func symbol(_ item: SidebarItem) -> String? {
        switch item {
        case .category(.all): return "square.grid.2x2"
        case .category(.needsYou): return "exclamationmark.circle"
        case .category(.skills): return "sparkles"
        case .category(.mcp): return "server.rack"
        case .category(.plugins): return "puzzlepiece.extension"
        case .category(.archive): return "archivebox"
        case .repository: return "shippingbox"
        case .addRepository: return "plus"
        case .sectionHeader, .separator: return nil
        }
    }

    /// Which row the model's sidebar target highlights.
    public static func item(for target: SidebarTarget) -> SidebarItem? {
        switch target {
        case .category(let category): return .category(category)
        case .repository(let id): return .repository(id: id)
        case .marketplace: return nil
        }
    }
}
