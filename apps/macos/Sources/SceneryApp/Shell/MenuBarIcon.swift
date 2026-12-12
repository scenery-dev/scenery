import AppKit

/// The menu bar icon: a TEMPLATE image (alpha only) made from the brand mark's silhouette, so macOS tints it for
/// light and dark menu bars and for the highlighted state. The mark is a light glyph on a dark tile; every
/// pixel that differs from the tile colour (read from the corner) becomes opaque, the tile becomes clear, and
/// the result is cropped to the glyph. With `badge`, a dot sits at the top right with a clear ring around it,
/// so it reads in one colour; the words (status line, accessibility label) carry the same message.
enum MenuBarIcon {
    static let size = NSSize(width: 18, height: 18)

    /// The mask (black, alpha from the mark) and the glyph's square in it (bottom-left origin), built once.
    private static let silhouette: (mask: CGImage, box: CGRect)? = {
        guard let rep = NSBitmapImageRep(data: BrandMarkData.png) else { return nil }
        let w = rep.pixelsWide, h = rep.pixelsHigh
        guard w > 4, h > 4, let background = rep.colorAt(x: 2, y: 2)?.usingColorSpace(.deviceRGB) else { return nil }
        // Premultiplied RGBA, row 0 at the top; black everywhere, so only the alpha byte carries the shape.
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        var minX = w, minY = h, maxX = -1, maxY = -1
        for y in 0..<h {
            for x in 0..<w {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { continue }
                let d = max(abs(c.redComponent - background.redComponent),
                            abs(c.greenComponent - background.greenComponent),
                            abs(c.blueComponent - background.blueComponent))
                // 0 below 0.12, 1 above 0.30: a soft edge, no halo from the tile's own noise.
                let alpha = min(1, max(0, (d - 0.12) / 0.18))
                pixels[(y * w + x) * 4 + 3] = UInt8((alpha * 255).rounded())
                if alpha > 0.5 {
                    minX = min(minX, x); maxX = max(maxX, x); minY = min(minY, y); maxY = max(maxY, y)
                }
            }
        }
        guard maxX > minX, maxY > minY,
              let provider = CGDataProvider(data: Data(pixels) as CFData),
              let mask = CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: w * 4,
                                 space: CGColorSpaceCreateDeviceRGB(),
                                 bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                                 provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
        else { return nil }
        // A square around the glyph with a pixel of room, in CGImage coordinates (origin at the top left).
        let side = CGFloat(max(maxX - minX, maxY - minY) + 3)
        let cx = CGFloat(minX + maxX + 1) / 2, cy = CGFloat(minY + maxY + 1) / 2
        return (mask, CGRect(x: cx - side / 2, y: cy - side / 2, width: side, height: side))
    }()

    static func image(badge: Bool) -> NSImage {
        let icon = NSImage(size: size, flipped: false) { rect in
            if let silhouette, let context = NSGraphicsContext.current?.cgContext,
               let glyph = silhouette.mask.cropping(to: silhouette.box) {
                context.interpolationQuality = .high
                context.draw(glyph, in: rect)
            } else {
                // The mark could not be read: a plain disc, so there is still an icon.
                NSColor.black.setFill()
                NSBezierPath(ovalIn: rect.insetBy(dx: 3, dy: 3)).fill()
            }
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
        icon.isTemplate = true
        return icon
    }
}
