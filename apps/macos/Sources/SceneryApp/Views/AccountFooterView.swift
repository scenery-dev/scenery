import SceneryKit
import SwiftUI

/// The account footer at the bottom of the main window's sidebar (the decisions are `AccountFooter`). Free mode:
/// who you are not, and a quiet link to connect. Teams mode: one row that opens the account menu.
struct AccountFooterView: View {
    @ObservedObject var model: AppModel
    /// The snapshot tool passes a footer that carries a name; the window always uses the model's.
    var override: AccountFooter?
    @StateObject private var presenter = MenuPresenter()
    @State private var hovering = false

    var body: some View {
        let footer = override ?? model.accountFooter
        Group {
            switch footer.mode {
            case .free: freeRow(footer)
            case .teams: teamsRow(footer)
            }
        }
        .padding(.horizontal, Theme.Metric.footerPadding)
        .padding(.vertical, Theme.Metric.gapSmall)
    }

    private func avatar(_ footer: AccountFooter) -> some View {
        Group {
            if let initials = footer.initials {
                Text(shown: initials)
                    .font(Theme.Font.captionMedium)
                    .foregroundColor(Theme.accentText)
                    .frame(width: Theme.Metric.footerIcon + 6, height: Theme.Metric.footerIcon + 6)
                    .background(Circle().fill(Theme.accentTint))
            } else {
                Image(systemName: "person.crop.circle")
                    .font(.system(size: Theme.Metric.footerIcon, weight: .regular))
                    .foregroundColor(Theme.textSecondary)
                    .frame(width: Theme.Metric.footerIcon + 6)
            }
        }
        .accessibilityHidden(true)
    }

    private func identity(_ footer: AccountFooter) -> some View {
        HStack(spacing: Theme.Metric.gapMedium) {
            avatar(footer)
            VStack(alignment: .leading, spacing: 1) {
                Text(shown: footer.primary)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.text)
                    .lineLimit(1).truncationMode(.middle)
                if let caption = footer.caption {
                    Text(shown: caption)
                        .font(Theme.Font.caption)
                        .foregroundColor(Theme.textSecondary)
                        .lineLimit(1).truncationMode(.tail)
                }
            }
            Spacer(minLength: 0)
        }
    }

    private func freeRow(_ footer: AccountFooter) -> some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapSmall) {
            identity(footer)
                .padding(.horizontal, Theme.Metric.gapSmall)
                .accessibilityElement(children: .combine)
                .accessibilityLabel(footer.accessibilityLabel)
            if let link = footer.linkTitle {
                Button(link) { model.openEnable() }
                    .buttonStyle(.plain)
                    .font(Theme.Font.caption)
                    .foregroundColor(Theme.accentText)
                    .disabled(!footer.linkEnabled)
                    .opacity(footer.linkEnabled ? 1 : Theme.Metric.disabledOpacity)
                    .padding(.leading, Theme.Metric.gapSmall + Theme.Metric.footerIcon + 6 + Theme.Metric.gapMedium)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func teamsRow(_ footer: AccountFooter) -> some View {
        Button {
            presenter.show(items(footer), above: true)
        } label: {
            HStack(spacing: Theme.Metric.gapSmall) {
                identity(footer)
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundColor(Theme.textTertiary)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, Theme.Metric.gapSmall)
            .frame(minHeight: Theme.Metric.footerRowHeight)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.rowRadius)
                .fill(hovering ? Theme.fill : Color.clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .background(MenuAnchor(presenter: presenter))
        .shownHelp(footer.tooltip)
        .accessibilityLabel(footer.accessibilityLabel)
        .accessibilityHint(Copy.text(.settingsPaneAccount))
    }

    private func items(_ footer: AccountFooter) -> [PopUpMenuButton.Item] {
        footer.menu.map { entry in
            PopUpMenuButton.Item(title: entry.title, isEnabled: entry.enabled, action: { run(entry.command) },
                                 linksOut: entry.linksOut, separatorBefore: entry.separatorBefore)
        }
    }

    /// Each command is the action Settings > Account already uses.
    private func run(_ command: AccountFooter.Command) {
        switch command {
        case .openAccountSettings: model.openAccountSettings()
        case .openPortal: model.openPortal(.home)
        case .signOut: model.requestSignOut()
        }
    }
}
