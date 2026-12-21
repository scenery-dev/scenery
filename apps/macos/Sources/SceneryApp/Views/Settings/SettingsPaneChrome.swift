import SceneryKit
import SwiftUI

/// The window's selected pane, shared by every pane view: only the selected one hosts the window's sheets.
@MainActor
final class SettingsSelection: ObservableObject {
    @Published var pane: SettingsPane

    init(_ pane: SettingsPane) { self.pane = pane }
}

/// What a pane shows (the window and the snapshots draw the same body).
struct SettingsPaneBody: View {
    @ObservedObject var model: AppModel
    let pane: SettingsPane

    @ViewBuilder var body: some View {
        switch pane {
        case .general: GeneralPane(model: model)
        case .teamsOffer: TeamsOfferPane(model: model)
        case .account: AccountPane(model: model)
        case .runner: RunnerPane(model: model)
        }
    }
}

/// The page's insets: 20 pt from the window's edge, 12 above the first group, 20 below the last.
enum SettingsPageMetric {
    static let horizontal: CGFloat = 20
    static let top: CGFloat = 12
    static let bottom: CGFloat = 20
    static let groupSpacing: CGFloat = 24
}

private struct PaneHeightKey: PreferenceKey {
    static var defaultValue: CGFloat { 0 }
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// One Settings pane's page: 600 wide, rows on the `page` colour, 20 pt from the window's edge. It reports its
/// content height, which is the height the window takes while the pane is selected.
struct SettingsPage<Content: View>: View {
    @ObservedObject var model: AppModel
    let pane: SettingsPane
    @ObservedObject var selection: SettingsSelection
    let onHeight: (CGFloat) -> Void
    @ViewBuilder let content: () -> Content

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SettingsPageMetric.groupSpacing) { content() }
                .padding(.horizontal, SettingsPageMetric.horizontal)
                .padding(.top, SettingsPageMetric.top)
                .padding(.bottom, SettingsPageMetric.bottom)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(GeometryReader { proxy in
                    Color.clear.preference(key: PaneHeightKey.self, value: proxy.size.height)
                })
        }
        .onPreferenceChange(PaneHeightKey.self) { onHeight($0) }
        .background(Theme.page)
        .modifier(PaneSheets(model: model, active: selection.pane == pane))
    }
}

private struct PaneSheets: ViewModifier {
    let model: AppModel
    let active: Bool

    @ViewBuilder func body(content: Content) -> some View {
        if active { content.modifier(PresentationHost(model: model, window: .settings)) } else { content }
    }
}

/// A group's heading: its title, and actions at the trailing edge.
struct SettingsHeading<Trailing: View>: View {
    let title: String
    let trailing: Trailing

    init(_ title: String, @ViewBuilder trailing: () -> Trailing) {
        self.title = title
        self.trailing = trailing()
    }

    var body: some View {
        HStack(spacing: 8) {
            Text(shown: title).font(Theme.Font.bodyMedium).foregroundColor(Theme.text)
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            trailing
        }
        .padding(.horizontal, 10)
        .frame(minHeight: 22)
    }
}

extension SettingsHeading where Trailing == EmptyView {
    init(_ title: String) { self.init(title, trailing: { EmptyView() }) }
}

/// A group with its heading above it.
struct SettingsSection<Content: View, Trailing: View>: View {
    let title: String
    let trailing: Trailing
    let rows: Content

    init(_ title: String, @ViewBuilder trailing: () -> Trailing, @ViewBuilder rows: () -> Content) {
        self.title = title
        self.trailing = trailing()
        self.rows = rows()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            SettingsHeading(title) { trailing }
            rows
        }
    }
}

extension SettingsSection where Trailing == EmptyView {
    init(_ title: String, @ViewBuilder rows: () -> Content) {
        self.init(title, trailing: { EmptyView() }, rows: rows)
    }
}

/// A value at the trailing edge of a row.
struct SettingsValue: View {
    let text: String
    var mono = false

    var body: some View {
        Text(shown: text).font(mono ? Theme.Font.mono : Theme.Font.body).foregroundColor(Theme.textSecondary)
            .textSelection(.enabled)
    }
}

/// What a running runner command is doing, and the message it ended with (Runner and Account panes).
struct RunnerWorkNotices: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if let work = model.runnerWork {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Copy.text(Self.workText(work))).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
            }
            .padding(.horizontal, 10)
        }
        if let message = model.runnerMessage {
            Text(shown: message).font(Theme.Font.caption).foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
                .scnNotice()
        }
    }

    private static func workText(_ work: AppModel.RunnerWork) -> CopyKey {
        switch work {
        case .refreshing: return .runnerRefreshing
        case .checking: return .runnerChecking
        case .restarting: return .runnerRestarting
        case .signingOut: return .runnerSigningOut
        case .signingIn: return .runnerSigningInAgain
        case .pairing: return .runnerPairing
        }
    }
}
