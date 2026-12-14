import SceneryKit
import SwiftUI

/// The Marketplace page (the sidebar's Marketplace row): what it is, the way to link a repository, and
/// the repositories linked so far.
struct MarketplaceView: View {
    @ObservedObject var model: AppModel
    let width: CGFloat

    var body: some View {
        let sources = model.marketReport?.sources ?? []
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            // Add Repository… is in the toolbar (and View > Add Repository…, Shift-Cmd-N).
            PageHeader(title: Copy.text(.sidebarMarketplace), subtitle: Copy.text(.marketplaceIntro), width: width,
                       busyText: model.isBusy ? (model.progress ?? Copy.text(.scanning)) : nil)
            PageBanners(model: model)
            if model.lastSummary != nil || model.actionMessage != nil {
                ActionNoticeView(summary: model.lastSummary, message: model.actionMessage, onDismiss: model.dismissSummary)
            }
            if sources.isEmpty {
                Text(Copy.text(.marketplaceNoRepositories))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnCard()
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(sources.enumerated()), id: \.element.id) { index, source in
                        if index > 0 { Divider() }
                        repositoryRow(source)
                    }
                }
                .scnCard(padding: EdgeInsets(top: 4, leading: Theme.Metric.cardHorizontal,
                                             bottom: 4, trailing: Theme.Metric.cardHorizontal))
            }
        }
        .frame(width: width, alignment: .leading)
    }

    private func repositoryRow(_ source: MarketSource) -> some View {
        let count = CatalogPresenter.rows(source).count
        let countText = count == 1 ? Copy.text(.sidebarCountOne) : Copy.format(.sidebarCountMany, count)
        return HStack(spacing: 12) {
            Button { model.selectSidebar(.repository(source.id)) } label: {
                HStack(spacing: 10) {
                    Image(systemName: "shippingbox")
                        .frame(width: 18)
                        .foregroundColor(Theme.textMuted)
                        .accessibilityHidden(true)
                    Text(source.id)
                        .font(Theme.Font.body)
                        .foregroundColor(Theme.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 12)
                    Text("\(count)")
                        .font(Theme.Font.meta)
                        .monospacedDigit()
                        .foregroundColor(Theme.textMuted)
                }
                .padding(.vertical, 10)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(source.id), \(countText)")
            .accessibilityAddTraits(.isButton)
            if source.webURL != nil {
                Button { ExternalLinks.openRepository(source) } label: {
                    HStack(spacing: 3) {
                        Text(Copy.text(.viewOnGitHub))
                        Image(systemName: "arrow.up.right").font(.system(size: 9, weight: .semibold))
                            .accessibilityHidden(true)
                    }
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.accent)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(Copy.text(.viewOnGitHub)), \(source.id)")
                .accessibilityAddTraits(.isLink)
                .help(source.url)
            }
        }
    }
}
