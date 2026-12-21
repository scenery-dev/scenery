import AppKit
import SceneryKit
import SwiftUI

/// The measures of the main window's pages besides the detail page: lists read in a column capped like a
/// reading column (rows do not stretch across a wide window), leading-aligned as the detail page is.
enum PageMetric {
    /// The widest a list (All tools, Action needed, Archive, a catalog) gets.
    static let listColumn: CGFloat = 860
    /// Status and Welcome: the detail page's own column.
    static let formColumn: CGFloat = DetailMetric.column
}

/// A page's header, laid out like the detail page's: the title, one quiet line of state, short notes, and the
/// page's own actions at the trailing edge (under the title when the column is narrow). While a run is going,
/// a small spinner and its progress line sit with the actions.
struct PageHeader<Actions: View>: View {
    let title: String
    var subtitle: String = ""
    var subtitleHelp: String? = nil
    var notes: [String] = []
    let width: CGFloat
    /// The progress line while the model runs something (nil: nothing runs).
    var busyText: String? = nil
    /// The width the page's own actions need on one line (0 when there are none).
    var actionsWidth: CGFloat = 0
    /// A run that starts while the page is up shows its line only once it has lasted this long, so a quick
    /// Remove or Undo does not flash it. A run already going when the page appears shows at once.
    static var busyDelay: UInt64 { 700_000_000 }
    @State private var busyShown = false
    @State private var appeared = false

    private var shownBusyText: String? { busyShown ? busyText : nil }

    @ViewBuilder let actions: () -> Actions

    private var busyWidth: CGFloat {
        guard let busyText = shownBusyText else { return 0 }
        let font = Theme.Font.NS.body
        return ceil((busyText as NSString).size(withAttributes: [.font: font]).width) + 24
    }

    var body: some View {
        let total = actionsWidth + busyWidth + (actionsWidth > 0 && busyWidth > 0 ? DetailMetric.actionSpacing : 0)
        DetailHeader(
            name: title, subtitle: subtitle, subtitleHelp: subtitleHelp, notes: notes, hasMark: false,
            width: width, actionsWidth: total,
            mark: { EmptyView() },
            actions: {
                if let busyText = shownBusyText {
                    HStack(spacing: 6) {
                        ProgressView().controlSize(.small)
                        Text(shown: busyText)
                            .font(Theme.Font.body)
                            .foregroundColor(Theme.textSecondary)
                            .lineLimit(1)
                    }
                    .accessibilityElement(children: .combine)
                }
                actions()
            })
        .task(id: busyText != nil) {
            defer { appeared = true }
            guard busyText != nil else { busyShown = false; return }
            if appeared { try? await Task.sleep(nanoseconds: Self.busyDelay) }
            if !Task.isCancelled { busyShown = true }
        }
    }
}

/// The notices above a table. The page's top inset (and a gap before the table) is added only while something is
/// showing, so a table with no notice keeps its header at the top; `body` is measured, not guessed, because a notice
/// can come from many places (progress line, banners, summaries, the Teams line).
struct NoticeBlock<Content: View>: View {
    static var topInset: CGFloat { 12 }
    private let content: Content
    @State private var height: CGFloat = 0

    init(@ViewBuilder _ content: () -> Content) { self.content = content() }

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) { content }
            .padding(.horizontal, Theme.Metric.pagePadding)
            .background(GeometryReader { proxy in
                Color.clear.preference(key: NoticeHeightKey.self, value: proxy.size.height)
            })
            .onPreferenceChange(NoticeHeightKey.self) { height = $0 }
            .padding(.top, height > 0 ? Self.topInset : 0)
            .padding(.bottom, height > 0 ? 8 : 0)
    }
}

private struct NoticeHeightKey: PreferenceKey {
    static var defaultValue: CGFloat { 0 }
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// The progress line of a page with no header of its own (the title is in the window's title bar). Shown with the
/// same delay as `PageHeader`'s, so a quick Remove or Undo does not flash it; nothing when no run is going.
struct BusyLine: View {
    let text: String?
    @State private var shown = false
    @State private var appeared = false

    var body: some View {
        Group {
            if shown, let text {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.small)
                    Text(shown: text)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.textSecondary)
                        .lineLimit(1)
                }
                .accessibilityElement(children: .combine)
            }
        }
        .task(id: text != nil) {
            defer { appeared = true }
            guard text != nil else { shown = false; return }
            if appeared { try? await Task.sleep(nanoseconds: PageHeader<EmptyView>.busyDelay) }
            if !Task.isCancelled { shown = true }
        }
    }
}

extension PageHeader where Actions == EmptyView {
    init(title: String, subtitle: String = "", subtitleHelp: String? = nil, notes: [String] = [], width: CGFloat,
         busyText: String? = nil) {
        self.init(title: title, subtitle: subtitle, subtitleHelp: subtitleHelp, notes: notes, width: width,
                  busyText: busyText, actionsWidth: 0, actions: { EmptyView() })
    }
}

/// The window's notices that belong to no single action: a runner error (with Retry), the launch notice, the sync
/// notice and the sign-in or runner notice. Pages that scroll as a whole (a tool's page, Status, Welcome) show every
/// one that is there, right under the title. A page with a table shows at most one of them (`TableNotices`).
struct PageBanners: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if model.error != nil { SystemNoticeView(model: model, notice: .error) }
        if model.launchNotice != nil { SystemNoticeView(model: model, notice: .launch) }
        if model.syncNoticeVisible, model.syncNotice != nil { SystemNoticeView(model: model, notice: .sync) }
        if model.signInNotice != nil {
            SystemNoticeView(model: model, notice: .signIn)
        } else if model.runnerListNotice != nil {
            SystemNoticeView(model: model, notice: .runner)
        }
    }
}

/// One system notice: its text and its buttons.
struct SystemNoticeView: View {
    @ObservedObject var model: AppModel
    let notice: SystemNotice

    var body: some View {
        switch notice {
        case .error:
            if let error = model.error { RootView.errorBanner(model, error) }
        case .launch:
            if let notice = model.launchNotice {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(shown: notice)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    Button(Copy.text(.dismiss)) { model.dismissLaunchNotice() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice()
            }
        case .sync:
            if let notice = model.syncNotice {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(shown: notice.text)
                            .font(Theme.Font.body)
                            .foregroundColor(Theme.text)
                        if let detail = notice.detail {
                            Text(shown: detail)
                                .font(Theme.Font.body)
                                .foregroundColor(Theme.textSecondary)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    Button(Copy.text(.tryAgain)) { model.retrySyncNow() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    Button(Copy.text(.dismiss)) { model.dismissSyncNotice() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice()
            }
        case .signIn:
            if let notice = model.signInNotice {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(shown: notice.text)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    if model.signInNoticeButtonVisible {
                        Button(Copy.text(.openSettings)) { model.openSignInNotice() }
                            .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice()
            }
        case .runner:
            // One typed line and one button: the runner facts the Status page used to carry.
            if let notice = model.runnerListNotice {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(shown: notice.text)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 12)
                    Button(notice.buttonTitle) { model.openRunnerNotice() }
                        .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice()
            }
        }
    }
}

/// The notices above a table: the progress line (not a notice), then at most two blocks, one system notice and one
/// action result, chosen by `NoticePresenter`. A notice that does not get a slot shows when the one ahead clears.
/// Every table page uses it, so a small window always has room for its table.
struct TableNotices: View {
    @ObservedObject var model: AppModel
    let page: NoticePage
    var busyText: String?
    /// The page's own line (shown only while nothing newer is).
    var pageNote: AnyView?

    var body: some View {
        let slots = model.noticeSlots(page: page, pageNote: pageNote != nil)
        BusyLine(text: busyText)
        if let system = slots.system { SystemNoticeView(model: model, notice: system) }
        if let result = slots.action { resultView(result) }
    }

    @ViewBuilder private func resultView(_ result: ActionResult) -> some View {
        switch result {
        case .actionSummary:
            ActionNoticeView(summary: model.lastSummary, message: model.actionMessage,
                             onDismiss: { model.dismissNotice(.actionSummary) })
        case .useCopy:
            if let notice = model.useCopyNotice {
                UseCopyNoticeView(notice: notice, onShow: { model.showBackupInFinder($0) },
                                  onPortal: { model.openUseCopyPortal() }, onDismiss: { model.dismissNotice(.useCopy) })
            }
        case .removed:
            if let notice = model.removeNotice {
                RemoveNoticeView(notice: notice, onPortal: { model.openRemovedInPortal() },
                                 onArchive: { model.openArchive() }, onDismiss: { model.dismissNotice(.removed) })
            }
        case .addedBack:
            if let notice = model.addBackNotice {
                PlainNoticeView(text: notice, onDismiss: { model.dismissNotice(.addedBack) })
            }
        case .syncUnavailable:
            Text(Copy.text(.syncStateUnavailable))
                .font(Theme.Font.body)
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .scnNotice()
        case .adoptionReport:
            AdoptionReportCard(model: model)
        case .pageNote:
            if let pageNote { pageNote }
        }
    }
}

/// A leading-aligned page in the main window (Status, Welcome): the detail page's column and padding, scrolling
/// as a whole, instead of a card floating in the middle of an empty window.
struct PageScreen<Content: View>: View {
    let column: CGFloat
    @ViewBuilder let content: (CGFloat) -> Content

    var body: some View {
        GeometryReader { geo in
            let width = min(max(0, geo.size.width - 2 * Theme.Metric.pagePadding), column)
            ScrollView {
                VStack(alignment: .leading, spacing: DetailMetric.sectionSpacing) {
                    content(width)
                }
                .frame(width: width, alignment: .topLeading)
                .padding(Theme.Metric.pagePadding)
                .frame(width: geo.size.width, alignment: .topLeading)
            }
        }
        .background(Theme.surface)
    }
}

extension ColorSchemeContrast {
    /// Increase Contrast: borders use the muted text colour.
    var scnBorder: Color { self == .increased ? Theme.textSecondary : Theme.hairline }
}

private struct ScnNotice: ViewModifier {
    func body(content: Content) -> some View {
        content
            .padding(.vertical, Theme.Metric.gapMedium)
            .padding(.horizontal, Theme.Metric.gapLarge)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.card).fill(Theme.raised))
    }
}

extension View {
    /// A notice: the raised fill, no border.
    func scnNotice() -> some View { modifier(ScnNotice()) }
}
