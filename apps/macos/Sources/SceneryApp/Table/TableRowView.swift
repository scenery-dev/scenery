import AppKit
import SceneryKit

/// The tool table's row: draws its selection as the teal tint, 6 pt radius, inset 10 pt left and right, and joins
/// into its neighbours when they are selected too. It looks the same whether or not the table has focus.
final class TableRowView: NSTableRowView {
    var joinsAbove = false { didSet { if joinsAbove != oldValue { needsDisplay = true } } }
    var joinsBelow = false { didSet { if joinsBelow != oldValue { needsDisplay = true } } }

    static let inset: CGFloat = 10
    static let radius: CGFloat = 6

    override var isEmphasized: Bool {
        get { false }
        set {}
    }

    override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }

    /// The faint mouse-over tint (set by the table; never on a selected row). Pointer-only, so it adds nothing
    /// to accessibility and does not touch the selection.
    var showsHover = false { didSet { if showsHover != oldValue { needsDisplay = true } } }

    override func drawBackground(in dirtyRect: NSRect) {
        guard showsHover, !isSelected else { return }
        Theme.Tokens.rowHover.nsColor.setFill()
        NSBezierPath(roundedRect: bounds.insetBy(dx: Self.inset, dy: 0), xRadius: Self.radius, yRadius: Self.radius).fill()
    }

    override func drawSelection(in dirtyRect: NSRect) {
        guard isSelected else { return }
        NSBezierPath(rect: bounds).addClip()
        var rect = bounds.insetBy(dx: Self.inset, dy: 0)
        // The view is flipped: the row above is at smaller y. A joined edge is squared by running past the bounds.
        if joinsAbove { rect.origin.y -= Self.radius; rect.size.height += Self.radius }
        if joinsBelow { rect.size.height += Self.radius }
        Theme.Tokens.accentTint.nsColor.setFill()
        NSBezierPath(roundedRect: rect, xRadius: Self.radius, yRadius: Self.radius).fill()
    }
}
