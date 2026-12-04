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

    var body: some View {
        let counts = model.saved.map { ResultsSections.categoryCounts($0.snapshot.inventory) } ?? [:]
        List(selection: Binding<SidebarCategory?>(
            get: { model.sidebarSelection },
            set: { if let new = $0 { model.sidebarSelection = new } })) {
            ForEach(SidebarCategory.allCases, id: \.self) { category in
                row(category, count: counts[category] ?? 0)
                    .tag(category as SidebarCategory?)
            }
        }
        .listStyle(.sidebar)
        .accessibilityLabel(Copy.text(.sidebarLabel))
        .background(Theme.chrome)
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
