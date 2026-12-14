import SceneryKit
import SwiftUI

/// The results screen's category list: a native source-list `List` with
/// single selection and arrow-key navigation. The selected row is highlighted by the row itself
/// (`Theme.sidebarSelected`), not by the list's own drawing, which is tinted clear. Settings is not here: it is
/// its own window (the app menu's Settings…, Cmd-,).
struct SidebarView: View {
    @ObservedObject var model: AppModel

    static let symbols: [SidebarCategory: String] = [
        .all: "square.grid.2x2", .needsYou: "exclamationmark.circle", .archive: "archivebox", .skills: "sparkles", .plugins: "puzzlepiece.extension", .mcp: "server.rack",
    ]

    /// The width of the trailing count column: a plain number and the badge are both centred in it.
    static let countColumn: CGFloat = 22

    /// Arrow keys and clicks on a new row go through the list's selection; a click on the row that is
    /// already highlighted never reaches that binding, so each row also reports its own click. Both end
    /// in `selectSidebar`, which shows the page and leaves any detail page.
    var body: some View {
        let counts = model.categoryCounts
        // All tools and Action needed (always there, with its count), then the kind rows. Under a hairline: the
        // Archive (no count: it is read only when opened). The Marketplace is pinned to the bottom of the sidebar.
        let order: [SidebarCategory] = [.all, .needsYou, .skills, .mcp, .plugins]
        List(selection: Binding<SidebarTarget?>(
            get: { model.sidebarTarget },
            set: { new in if let new { model.selectSidebar(new) } })) {
            ForEach(order, id: \.self) { category in
                // Action needed shows no number at all when nothing needs the user.
                categoryRow(category, count: category == .needsYou
                    ? (model.needsYouCount > 0 ? model.needsYouCount : nil) : counts[category] ?? 0)
            }
            // A hairline, not a blank gap, sets the Archive apart from what is on this Mac.
            Section(header: Rectangle().fill(Theme.border).frame(height: Theme.Metric.hairline)
                .padding(.leading, 2).padding(.trailing, 14).accessibilityHidden(true)) {
                categoryRow(.archive, count: nil)
            }
        }
        .listStyle(.sidebar)
        .tint(.clear)  // our own row highlight is the only one
        .accessibilityLabel(Copy.text(.sidebarLabel))
        .safeAreaInset(edge: .bottom, spacing: 0) { if model.marketplaceVisible { marketplaceBlock } }
        .background(Theme.chrome)
    }

    private func categoryRow(_ category: SidebarCategory, count: Int?) -> some View {
        row(category, count: count)
            .tag(SidebarTarget.category(category) as SidebarTarget?)
            .simultaneousGesture(TapGesture().onEnded { model.selectSidebar(.category(category)) })
    }

    /// The Marketplace and its linked repositories, pinned to the bottom of the sidebar (outside the list, so
    /// they are reached by click, not by the list's arrow keys).
    private var marketplaceBlock: some View {
        VStack(alignment: .leading, spacing: 2) {
            Rectangle().fill(Theme.border).frame(height: Theme.Metric.hairline)
                .padding(.bottom, 6).accessibilityHidden(true)
            Button { model.selectSidebar(.marketplace) } label: { marketplaceRow }.buttonStyle(.plain)
            ForEach(model.marketReport?.sources ?? []) { source in
                Button { model.selectSidebar(.repository(source.id)) } label: { repositoryRow(source) }.buttonStyle(.plain)
            }
        }
        .padding(.horizontal, 16)  // lines the row and its hairline up with the list's rows
        .padding(.bottom, 10)
        .background(Theme.chrome)
    }

    /// One sidebar row's look: icon, title, optional count, and the selected highlight.
    private func rowLabel(symbol: String, title: String, truncation: Text.TruncationMode = .tail,
                          count: Int?, badge: RowMark? = nil, selected: Bool) -> some View {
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
            if let count, let badge, let tint = Theme.MarkTokens.token(badge)?.color {
                // Action needed: a filled capsule in the worst row's mark colour. The shape, not only the
                // colour, sets it apart from the plain counts.
                Text("\(count)")
                    .font(.system(size: 11, weight: .semibold))
                    .monospacedDigit()
                    .foregroundColor(Theme.card)
                    .padding(.horizontal, 6)
                    .frame(minWidth: 18, minHeight: 16)
                    .background(Capsule().fill(tint))
                    .frame(minWidth: Self.countColumn)
            } else if let count {
                // Centred in the same column as the badge, so every row's number lines up.
                Text("\(count)")
                    .font(Theme.Font.meta)
                    .monospacedDigit()
                    .foregroundColor(selected ? Theme.text : Theme.textMuted)
                    .frame(minWidth: Self.countColumn)
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .background(RoundedRectangle(cornerRadius: Theme.Metric.input)
            .fill(selected ? Theme.sidebarSelected : Color.clear))
        .contentShape(Rectangle())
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

    private func row(_ category: SidebarCategory, count: Int?) -> some View {
        let selected = model.sidebarTarget == .category(category)
        let badge = category == .needsYou ? model.needsYouBadge : nil
        let counted = count.map { "\(category.title), \($0 == 1 ? Copy.text(.sidebarCountOne) : Copy.format(.sidebarCountMany, $0))" }
            ?? category.title
        return rowLabel(symbol: Self.symbols[category] ?? "circle", title: category.title, count: count, badge: badge,
                        selected: selected)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(badge.map { "\(counted), \($0.label)" } ?? counted)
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
