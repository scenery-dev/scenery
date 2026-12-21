import SceneryKit
import SwiftUI

/// The row's "..." button: a quiet, borderless ellipsis that opens a menu under itself.
/// The menu is built when the button is clicked.
struct QuietMoreButton: View {
    let label: String
    let menu: () -> [PopUpMenuButton.Item]
    @StateObject private var presenter = MenuPresenter()

    private var moreLabel: String { String(format: Copy.text(.moreActionsFor), label) }

    var body: some View {
        Button {
            presenter.show(menu())
        } label: {
            Image(systemName: "ellipsis")
                .font(Theme.Font.body)
                .foregroundColor(Theme.textTertiary)
                .frame(width: 22, height: 22)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .background(QuietMenuAnchor(presenter: presenter))
        .shownHelp(moreLabel)
        .accessibilityLabel(moreLabel)
    }
}

private struct QuietMenuAnchor: NSViewRepresentable {
    let presenter: MenuPresenter
    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        presenter.anchor = view
        return view
    }
    func updateNSView(_ view: NSView, context: Context) { presenter.anchor = view }
}
