// Builds the app icon from Resources/AppIconArt.png: writes apps/macos/Resources/AppIcon.icns
// and the toolbar mark in Sources/SceneryApp/Style/BrandMarkData.swift.
// Dev only; the .icns is committed. Run from anywhere:
//   swift apps/macos/scripts/make-icon.swift
// `--menu-bar-only` writes just the menu bar template (Sources/SceneryApp/Shell/MenuBarIconData.swift).
// Uses only AppKit, sips and iconutil.
import AppKit

let macos = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
let output = macos.appendingPathComponent("Resources/AppIcon.icns")
let artwork = macos.appendingPathComponent("Resources/AppIconArt.png")
/// How much of the tile's width the artwork square covers (500 px of a 651 px tile in the source).
let artShare: CGFloat = 500.0 / 651.0

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255, alpha: alpha)
}

/// The icon at `size` px: the tile (the artwork's own background colour) with the artwork centred.
func render(size: Int, tile: NSRect, radius: CGFloat) -> Data {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
        samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
        bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

    // The artwork is a square cut from inside the tile of the owner's logo sheet; its own
    // background is the tile colour. One corner pixel is stretched over the tile, so both go
    // through the same colour handling.
    let art = NSBitmapImageRep(data: try! Data(contentsOf: artwork))!
    NSGraphicsContext.saveGraphicsState()
    NSBezierPath(roundedRect: tile, xRadius: radius, yRadius: radius).addClip()
    art.draw(in: tile, from: NSRect(x: 2, y: 2, width: 1, height: 1), operation: .sourceOver, fraction: 1,
             respectFlipped: false, hints: nil)
    NSGraphicsContext.restoreGraphicsState()
    let side = tile.width * artShare
    NSGraphicsContext.current!.imageInterpolation = .high
    art.draw(in: NSRect(x: tile.midX - side / 2, y: tile.midY - side / 2, width: side, height: side))

    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
}

/// The macOS icon grid: an 824 pt rounded square centred on a 1024 canvas.
func master() -> Data {
    render(size: 1024, tile: NSRect(x: 100, y: 100, width: 824, height: 824), radius: 185)
}

/// The menu bar template: the artwork's glyph as black with alpha only (every pixel that differs from the tile
/// colour, read from the corner, becomes opaque), cropped to the glyph and scaled to 18 pt at 1x, 2x and 3x.
/// macOS tints a template image, so the colour never matters.
func writeMenuBarTemplate() {
    let art = NSBitmapImageRep(data: try! Data(contentsOf: artwork))!
    let w = art.pixelsWide, h = art.pixelsHigh
    let bg = art.colorAt(x: 2, y: 2)!.usingColorSpace(.deviceRGB)!
    var pixels = [UInt8](repeating: 0, count: w * h * 4)
    var minX = w, minY = h, maxX = -1, maxY = -1
    for y in 0..<h {
        for x in 0..<w {
            let c = art.colorAt(x: x, y: y)!.usingColorSpace(.deviceRGB)!
            let d = max(abs(c.redComponent - bg.redComponent), abs(c.greenComponent - bg.greenComponent),
                        abs(c.blueComponent - bg.blueComponent))
            // 0 below 0.12, 1 above 0.30: a soft edge with no halo from the tile's own noise.
            let alpha = min(1, max(0, (d - 0.12) / 0.18))
            pixels[(y * w + x) * 4 + 3] = UInt8((alpha * 255).rounded())
            if alpha > 0.5 { minX = min(minX, x); maxX = max(maxX, x); minY = min(minY, y); maxY = max(maxY, y) }
        }
    }
    let provider = CGDataProvider(data: Data(pixels) as CFData)!
    let mask = CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: w * 4,
                       space: CGColorSpaceCreateDeviceRGB(),
                       bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                       provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)!
    // A square around the glyph that fills 16 of the 18 points.
    let side = CGFloat(max(maxX - minX, maxY - minY) + 1) * 18 / 16
    let cx = CGFloat(minX + maxX + 1) / 2, cy = CGFloat(minY + maxY + 1) / 2
    let glyph = mask.cropping(to: CGRect(x: cx - side / 2, y: cy - side / 2, width: side, height: side))!
    var entries: [String] = []
    for scale in 1...3 {
        let px = 18 * scale
        let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8,
                                   samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                                   bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.saveGraphicsState()
        let context = NSGraphicsContext(bitmapImageRep: rep)!
        NSGraphicsContext.current = context
        context.cgContext.interpolationQuality = .high
        context.cgContext.draw(glyph, in: CGRect(x: 0, y: 0, width: px, height: px))
        NSGraphicsContext.restoreGraphicsState()
        let data = rep.representation(using: .png, properties: [:])!
        entries.append("    static let png\(scale)x = Data(base64Encoded: \"\(data.base64EncodedString())\")!")
    }
    let source = """
        // Generated by apps/macos/scripts/make-icon.swift; do not edit.
        import Foundation

        /// The menu bar template image (black, alpha only), 18 pt at 1x, 2x and 3x.
        enum MenuBarIconData {
        \(entries.joined(separator: "\n"))
        }

        """
    let out = macos.appendingPathComponent("Sources/SceneryApp/Shell/MenuBarIconData.swift")
    try! source.write(to: out, atomically: true, encoding: .utf8)
    print("wrote \(out.path)")
}

if CommandLine.arguments.contains("--menu-bar-only") {
    writeMenuBarTemplate()
    exit(0)
}

func run(_ tool: String, _ args: [String]) {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: tool)
    p.arguments = args
    p.standardOutput = FileHandle.nullDevice
    try! p.run()
    p.waitUntilExit()
    guard p.terminationStatus == 0 else {
        FileHandle.standardError.write(Data("\(tool) failed\n".utf8))
        exit(1)
    }
}

let work = FileManager.default.temporaryDirectory.appendingPathComponent("scenery-icon-\(getpid())")
let iconset = work.appendingPathComponent("AppIcon.iconset")
try! FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
defer { try? FileManager.default.removeItem(at: work) }

let png = work.appendingPathComponent("master.png")
try! master().write(to: png)
for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let px = points * scale
        let name = scale == 1 ? "icon_\(points)x\(points).png" : "icon_\(points)x\(points)@2x.png"
        run("/usr/bin/sips", ["-z", "\(px)", "\(px)", png.path, "--out", iconset.appendingPathComponent(name).path])
    }
}
try? FileManager.default.createDirectory(at: output.deletingLastPathComponent(), withIntermediateDirectories: true)
run("/usr/bin/iconutil", ["-c", "icns", iconset.path, "-o", output.path])
print("wrote \(output.path)")

// The toolbar mark: the same tile with no margin and square corners (the view rounds them),
// embedded in the app's source so it needs no resource bundle.
let markPx = 88
let mark = render(size: markPx, tile: NSRect(x: 0, y: 0, width: markPx, height: markPx), radius: 0)
let markSource = """
    // Generated by apps/macos/scripts/make-icon.swift; do not edit.
    import Foundation

    /// The brand mark as PNG data, \(markPx) px square.
    enum BrandMarkData {
        static let png = Data(base64Encoded: "\(mark.base64EncodedString())")!
    }

    """
let markOutput = macos.appendingPathComponent("Sources/SceneryApp/Style/BrandMarkData.swift")
try! markSource.write(to: markOutput, atomically: true, encoding: .utf8)
print("wrote \(markOutput.path)")
writeMenuBarTemplate()
