import SceneryKit
import SwiftUI

/// The first screen: text only, a left-aligned block in a 600 x 380 window sized to it. In a bigger window (full
/// screen, or one the user resized) the block is centred and the window is left alone.
struct WelcomeView: View {
    @ObservedObject var model: AppModel
    let onScan: () -> Void

    private static let lines: [(symbol: String, key: CopyKey)] = [
        ("magnifyingglass", .welcomeLineScan),
        ("archivebox", .welcomeLineBackup),
        ("exclamationmark.circle", .welcomeLineAction),
    ]

    var body: some View {
        // The block centred in the window, however large. Its own height is the window's minimum content height (the
        // hosting view reports it), so a runner error or notice that makes it taller grows the window; nothing scrolls.
        block
            .frame(maxWidth: WelcomeWindowSizing.welcomeSize.width)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .center)
            .background(Theme.background)
    }

    private var block: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(Copy.text(.appName))
                .font(.system(size: 15, weight: .medium))
                .foregroundColor(Theme.accentText)
            Text(Copy.text(.welcomeTitle))
                .font(.system(size: 22, weight: .medium))
                .foregroundColor(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(Array(Self.lines.enumerated()), id: \.offset) { _, line in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Image(systemName: line.symbol)
                        .font(.system(size: 14))
                        .foregroundColor(Theme.accent)
                        .frame(width: 20)
                        .accessibilityHidden(true)
                    Text(Copy.text(line.key))
                        .font(.system(size: 13))
                        .foregroundColor(Theme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            PageBanners(model: model)
            HStack(spacing: 16) {
                Button(Copy.text(.getStartedButton), action: onScan)
                    .scnButton(.primary, isDefault: true)
                    .disabled(model.isBusy)
                // Shown only where the Enable page can open (not once a Scenery runner is installed).
                if model.enableVisible {
                    Button(Copy.text(.welcomeCompanyLink)) { model.openEnable() }
                        .scnButton(.link)
                        .disabled(model.isBusy)
                }
                // Always laid out, drawn only while a run goes, so starting one never changes the block's height.
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(model.progress ?? Copy.text(.scanning))
                        .font(.system(size: 13)).foregroundColor(Theme.textSecondary).lineLimit(1)
                }
                .opacity(model.isBusy ? 1 : 0)
                .accessibilityHidden(!model.isBusy)
            }
            HStack(spacing: 4) {
                Text(Copy.text(.welcomeTeamsLine))
                    .font(.system(size: 11)).foregroundColor(Theme.textSecondary)
                Button(Copy.text(.welcomeLearnMore)) { ExternalLinks.openScenerySite() }
                    .scnButton(.link, size: .small, leavesApp: false)
                    .accessibilityHint(Copy.text(.opensInBrowser))
            }
        }
        .padding(EdgeInsets(top: 64, leading: 48, bottom: 36, trailing: 48))
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
