import SceneryKit
import SwiftUI

/// The row's "..." button: a quiet, borderless ellipsis that opens a menu under itself.
/// The menu is built when the button is clicked.
struct QuietMoreButton: View {
    let label: String
    let menu: () -> [PopUpMenuButton.Item]
    @StateObject private var presenter = MenuPresenter()

    var body: some View {
        Button {
            presenter.show(menu())
        } label: {
            Image(systemName: "ellipsis")
                .font(.system(size: 13))
                .foregroundColor(Theme.textTertiary)
                .frame(width: 22, height: 22)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .background(QuietMenuAnchor(presenter: presenter))
        .help(label)
        .accessibilityLabel(String(format: Copy.text(.moreActionsFor), label))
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
