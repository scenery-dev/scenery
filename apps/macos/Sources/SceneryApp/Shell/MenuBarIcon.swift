import AppKit
import SceneryKit

/// The menu bar icon: a TEMPLATE image (black, alpha only; made once by `scripts/make-icon.swift` from the
/// brand artwork, 18 pt at 1x/2x/3x), so macOS tints it for light and dark menu bars and for the highlighted
/// state. With `badge`, a dot sits at the top right with a clear ring around it, so it reads in one colour; the
/// words (status line, accessibility label) carry the same message.
enum MenuBarIcon {
    static let size = NSSize(width: 18, height: 18)

    private static let glyph: NSImage = {
        let image = NSImage(size: size)
        for data in [MenuBarIconData.png1x, MenuBarIconData.png2x, MenuBarIconData.png3x] {
            guard let rep = NSBitmapImageRep(data: data) else { continue }
            rep.size = size  // 18 pt whatever the pixel count: that is what makes 2x and 3x sharp
            image.addRepresentation(rep)
        }
        return image
    }()

    static func image(badge: Bool) -> NSImage {
        let icon = NSImage(size: size, flipped: false) { rect in
            glyph.draw(in: rect)
            if badge, let context = NSGraphicsContext.current?.cgContext {
                let dot = NSRect(x: rect.maxX - 6, y: rect.maxY - 6, width: 5, height: 5)
                context.setBlendMode(.destinationOut)
                NSBezierPath(ovalIn: dot.insetBy(dx: -1.5, dy: -1.5)).fill()
                context.setBlendMode(.normal)
                NSColor.black.setFill()
                NSBezierPath(ovalIn: dot).fill()
            }
            return true
        }
        icon.isTemplate = MenuBarModel.iconIsTemplate
        return icon
    }
}
