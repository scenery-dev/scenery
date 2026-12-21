import SceneryKit
import SwiftUI

extension Text {
    /// Text that may hold a runner-provided name, path, description or finding: hidden characters (bidi controls,
    /// zero-width and other control or format characters) are shown as codes like ⟨U+202E⟩ (`VisibleText.escaped`).
    /// App strings hold none, so a whole sentence built from `Copy` and a name can go through it.
    init(shown text: String) { self.init(verbatim: VisibleText.escaped(text)) }
}

extension View {
    /// A tooltip shown the same way as `Text(shown:)`.
    func shownHelp(_ text: String) -> some View { help(VisibleText.escaped(text)) }
}
