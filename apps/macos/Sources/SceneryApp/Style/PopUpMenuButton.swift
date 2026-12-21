import AppKit
import SceneryKit
import SwiftUI

/// A button drawn with `ScnButtonStyle` that opens a standard menu under
/// itself. Works with the keyboard (Space / Return on the focused button).
struct PopUpMenuButton: View {
    struct Item {
        let title: String
        let isEnabled: Bool
        let action: () -> Void
        /// Drawn in red (Remove).
        var isDestructive = false
        /// Shows the leaves-app arrow (opens a page outside the app).
        var linksOut = false
        /// A separator line above the item.
        var separatorBefore = false
    }

    let title: String
    let variant: ScnButtonStyle.Variant
    let items: [Item]
    /// An SF Symbol label instead of the title and chevron; the title stays its accessibility label and tooltip.
    var symbol: String?
    var size: ScnButtonStyle.Size = .md
    @StateObject private var presenter = MenuPresenter()

    var body: some View {
        Button {
            presenter.show(items)
        } label: {
            if let symbol {
                Image(systemName: symbol)
                    .accessibilityLabel(title)
                    .shownHelp(title)
            } else {
                HStack(spacing: 6) {
                    Text(shown: title)
                    Image(systemName: "chevron.down")
                        .font(.system(size: 11, weight: .semibold))
                        .accessibilityHidden(true)
                }
            }
        }
        .buttonStyle(ScnButtonStyle(variant, size: size))
        .background(MenuAnchor(presenter: presenter))

    }
}

@MainActor
final class MenuPresenter: NSObject, ObservableObject {
    weak var anchor: NSView?
    private var actions: [() -> Void] = []

    func show(_ items: [PopUpMenuButton.Item], above: Bool = false) {
        guard let anchor else { return }
        actions = items.map(\.action)
        let menu = NSMenu()
        menu.autoenablesItems = false
        for (index, item) in items.enumerated() {
            let entry = NSMenuItem(title: item.title, action: #selector(pick(_:)), keyEquivalent: "")
            entry.target = self
            entry.tag = index
            entry.isEnabled = item.isEnabled
            if item.isDestructive {
                entry.attributedTitle = NSAttributedString(
                    string: item.title, attributes: [.foregroundColor: NSColor.systemRed])
            }
            if item.linksOut { entry.image = ExternalLinkArrow.image }
            if item.separatorBefore { menu.addItem(.separator()) }
            menu.addItem(entry)
        }
        // The menu's top-left corner goes at the point: under the anchor, or (the footer) above it.
        let y: CGFloat
        if above {
            y = anchor.isFlipped ? -4 - menu.size.height : anchor.bounds.height + 4 + menu.size.height
        } else {
            y = anchor.isFlipped ? anchor.bounds.height + 4 : -4
        }
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: y), in: anchor)
    }

    @objc private func pick(_ sender: NSMenuItem) {
        guard actions.indices.contains(sender.tag) else { return }
        actions[sender.tag]()
    }
}

struct MenuAnchor: NSViewRepresentable {
    let presenter: MenuPresenter

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        presenter.anchor = view
        return view
    }

    func updateNSView(_ view: NSView, context: Context) { presenter.anchor = view }
}
