import SceneryKit
import SwiftUI

/// The results screen's category list: a native source-list `List` with
/// single selection and arrow-key navigation. The list draws the selection
/// itself, with the default foreground colours.
struct SidebarView: View {
    @ObservedObject var model: AppModel

    static let symbols: [SidebarCategory: String] = [
        .all: "square.grid.2x2", .skills: "sparkles", .plugins: "puzzlepiece.extension", .mcp: "server.rack",
    ]

    /// What the list selects: an installed category or a linked repository.
    enum Item: Hashable {
        case category(SidebarCategory)
        case repository(String)
    }

    private var selection: Item? {
        if model.marketplaceVisible, let id = model.marketSourceID { return .repository(id) }
        return .category(model.sidebarSelection)
    }

    var body: some View {
        let counts = model.saved.map { ResultsSections.categoryCounts($0.snapshot.inventory) } ?? [:]
        List(selection: Binding<Item?>(
            get: { selection },
            set: { new in
                switch new {
                case .category(let category)?: model.sidebarSelection = category
                case .repository(let id)?: model.showRepository(id)
                case nil: break
                }
            })) {
            ForEach(SidebarCategory.allCases, id: \.self) { category in
                row(category, count: counts[category] ?? 0)
                    .tag(Item.category(category) as Item?)
            }
            if model.marketplaceVisible {
                Section(header: Text(Copy.text(.sidebarMarketplace))) {
                    ForEach(model.marketReport?.sources ?? []) { source in
                        repositoryRow(source)
                            .tag(Item.repository(source.id) as Item?)
                    }
                    addRow
                }
            }
        }
        .listStyle(.sidebar)
        .accessibilityLabel(Copy.text(.sidebarLabel))
        .background(Theme.chrome)
    }

    private func repositoryRow(_ source: MarketSource) -> some View {
        let selected = model.marketSourceID == source.id
        let count = CatalogPresenter.rows(source).count
        return HStack(spacing: 8) {
            Image(systemName: "shippingbox")
                .frame(width: 18)
                .accessibilityHidden(true)
            Text(source.id)
                .font(.system(size: 14))
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 4)
            Text("\(count)")
                .font(Theme.Font.meta)
                .monospacedDigit()
                .foregroundColor(selected ? nil : Theme.textMuted)
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(source.id), \(count == 1 ? Copy.text(.sidebarCountOne) : Copy.format(.sidebarCountMany, count))")
        .accessibilityAddTraits(selected ? .isSelected : [])
        .contextMenu {
            Button(Copy.text(.refreshRepository)) { Task { await model.refreshRepository(source.id) } }
                .disabled(model.isBusy)
            Button(Copy.text(.removeRepositoryMenu)) { model.requestRemoveRepository(source.id) }
                .disabled(model.isBusy)
        }
    }

    /// Not selectable: it opens the Add repository sheet.
    private var addRow: some View {
        Button { model.requestAddRepository() } label: {
            HStack(spacing: 8) {
                Image(systemName: "plus")
                    .frame(width: 18)
                    .accessibilityHidden(true)
                Text(Copy.text(.addRepository))
                    .font(.system(size: 14))
                    .lineLimit(1)
                Spacer(minLength: 4)
            }
            .padding(.vertical, 3)
            .padding(.horizontal, 6)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!model.canAddRepository)
        .accessibilityLabel(Copy.text(.addRepository))
    }

    private func row(_ category: SidebarCategory, count: Int) -> some View {
        let selected = model.sidebarSelection == category
        return HStack(spacing: 8) {
            Image(systemName: Self.symbols[category] ?? "circle")
                .frame(width: 18)
                .accessibilityHidden(true)
            Text(category.title)
                .font(.system(size: 14))
                .lineLimit(1)
            Spacer(minLength: 4)
            Text("\(count)")
                .font(Theme.Font.meta)
                .monospacedDigit()
                .foregroundColor(selected ? nil : Theme.textMuted)
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(category.title), \(count == 1 ? Copy.text(.sidebarCountOne) : Copy.format(.sidebarCountMany, count))")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

#if DEBUG
/// The sidebar and the screen side by side. The real window builds the same
/// split with an `NSSplitViewController`; this is what the snapshot tool draws.
struct ShellPreview: View {
    @ObservedObject var model: AppModel

    var body: some View {
        HStack(spacing: 0) {
            if model.resultsShowing {
                SidebarView(model: model).frame(width: 248)
                Rectangle().fill(Theme.border).frame(width: Theme.Metric.hairline)
            }
            RootView(model: model)
        }
    }
}
#endif
