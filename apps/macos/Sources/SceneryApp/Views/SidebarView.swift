import SceneryKit
import SwiftUI

/// The results screen's category list: a native source-list `List` with
/// single selection and arrow-key navigation. The selected row is highlighted by the row itself
/// (`Theme.sidebarSelected`), not by the list's own drawing, which is tinted clear. Settings sits
/// pinned below the list, apart from the other rows.
struct SidebarView: View {
    @ObservedObject var model: AppModel

    static let symbols: [SidebarCategory: String] = [
        .all: "square.grid.2x2", .needsYou: "exclamationmark.circle", .skills: "sparkles", .plugins: "puzzlepiece.extension", .mcp: "server.rack",
    ]

    /// Arrow keys and clicks on a new row go through the list's selection; a click on the row that is
    /// already highlighted never reaches that binding, so each row also reports its own click. Both end
    /// in `selectSidebar`, which shows the page and leaves any detail page.
    var body: some View {
        let counts = model.saved.map { ResultsSections.categoryCounts($0.snapshot.inventory) } ?? [:]
        List(selection: Binding<SidebarTarget?>(
            get: { model.settingsShowing ? nil : model.sidebarTarget },
            set: { new in if let new { model.selectSidebar(new) } })) {
            if model.needsYouCount > 0 {
                // Teams mode, only while something needs the user: first, above All.
                row(.needsYou, count: model.needsYouCount)
                    .tag(SidebarTarget.category(.needsYou) as SidebarTarget?)
                    .simultaneousGesture(TapGesture().onEnded { model.selectSidebar(.category(.needsYou)) })
            }
            ForEach(SidebarCategory.allCases, id: \.self) { category in
                row(category, count: counts[category] ?? 0)
                    .tag(SidebarTarget.category(category) as SidebarTarget?)
                    .simultaneousGesture(TapGesture().onEnded { model.selectSidebar(.category(category)) })
            }
            if model.marketplaceVisible {
                // A hairline, not a blank gap, sets the Marketplace apart from what is on this Mac.
                Section(header: Rectangle().fill(Theme.border).frame(height: Theme.Metric.hairline)
                    .padding(.leading, 2).padding(.trailing, 14).accessibilityHidden(true)) {
                    marketplaceRow
                        .tag(SidebarTarget.marketplace as SidebarTarget?)
                        .simultaneousGesture(TapGesture().onEnded { model.selectSidebar(.marketplace) })
                    ForEach(model.marketReport?.sources ?? []) { source in
                        repositoryRow(source)
                            .tag(SidebarTarget.repository(source.id) as SidebarTarget?)
                            .simultaneousGesture(TapGesture().onEnded { model.selectSidebar(.repository(source.id)) })
                    }
                }
            }
        }
        .listStyle(.sidebar)
        .tint(.clear)  // our own row highlight is the only one
        .accessibilityLabel(Copy.text(.sidebarLabel))
        .safeAreaInset(edge: .bottom, spacing: 0) { settingsFooter }
        .background(Theme.chrome)
    }

    /// One sidebar row's look: icon, title, optional count, and the selected highlight.
    private func rowLabel(symbol: String, title: String, truncation: Text.TruncationMode = .tail,
                          count: Int?, selected: Bool) -> some View {
        HStack(spacing: 8) {
            Image(systemName: symbol)
                .frame(width: 18)
                .foregroundColor(selected ? Theme.accent : Theme.text)
                .accessibilityHidden(true)
            Text(title)
                .font(.system(size: 14))
                .foregroundColor(Theme.text)
                .lineLimit(1)
                .truncationMode(truncation)
            Spacer(minLength: 4)
            if let count {
                Text("\(count)")
                    .font(Theme.Font.meta)
                    .monospacedDigit()
                    .foregroundColor(selected ? Theme.text : Theme.textMuted)
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .background(RoundedRectangle(cornerRadius: Theme.Metric.input)
            .fill(selected ? Theme.sidebarSelected : Color.clear))
        .contentShape(Rectangle())
    }

    /// Settings, pinned to the bottom edge under a hairline.
    private var settingsFooter: some View {
        let selected = model.settingsShowing
        return VStack(spacing: 0) {
            Rectangle().fill(Theme.border).frame(height: Theme.Metric.hairline)
            Button { model.selectSidebar(.settings) } label: {
                rowLabel(symbol: "gearshape", title: Copy.text(.sidebarSettings), count: nil, selected: selected)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(Copy.text(.sidebarSettings))
            .accessibilityAddTraits(selected ? .isSelected : [])
            .padding(.horizontal, 16)  // lines the icon and title up with the list rows
            .padding(.top, 8)
            .padding(.bottom, 12)
        }
        .background(Theme.chrome)
    }

    private func repositoryRow(_ source: MarketSource) -> some View {
        let selected = model.sidebarTarget == .repository(source.id)
        let count = CatalogPresenter.rows(source).count
        return rowLabel(symbol: "shippingbox", title: source.id, truncation: .middle, count: count, selected: selected)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(source.id), \(count == 1 ? Copy.text(.sidebarCountOne) : Copy.format(.sidebarCountMany, count))")
        .accessibilityAddTraits(selected ? .isSelected : [])
        .contextMenu {
            if source.webURL != nil {
                Button(Copy.text(.viewOnGitHub)) { ExternalLinks.openRepository(source) }
            }
            Button(Copy.text(.refreshRepository)) { Task { await model.refreshRepository(source.id) } }
                .disabled(model.isBusy)
            Button(Copy.text(.removeRepositoryMenu)) { model.requestRemoveRepository(source.id) }
                .disabled(model.isBusy)
        }
    }

    private var marketplaceRow: some View {
        let selected = model.sidebarTarget == .marketplace
        return rowLabel(symbol: "bag", title: Copy.text(.sidebarMarketplace), count: nil, selected: selected)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Copy.text(.sidebarMarketplace))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func row(_ category: SidebarCategory, count: Int) -> some View {
        let selected = model.sidebarTarget == .category(category)
        return rowLabel(symbol: Self.symbols[category] ?? "circle", title: category.title, count: count, selected: selected)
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
