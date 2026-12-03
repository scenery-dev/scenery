// Draws the app icon and writes apps/macos/Resources/AppIcon.icns.
// Dev only; the .icns is committed. Run from anywhere:
//   swift apps/macos/scripts/make-icon.swift
// Uses only AppKit, sips and iconutil.
import AppKit

let macos = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
let output = macos.appendingPathComponent("Resources/AppIcon.icns")

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255, alpha: alpha)
}

func master() -> Data {
    let size = 1024
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
        samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
        bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

    // The macOS icon grid: an 824 pt rounded square centred on the canvas.
    let tile = NSRect(x: 100, y: 100, width: 824, height: 824)
    color(0x05070C).setFill()
    NSBezierPath(roundedRect: tile, xRadius: 185, yRadius: 185).fill()

    let ring = NSBezierPath(ovalIn: tile.insetBy(dx: 132, dy: 132))
    ring.lineWidth = 12
    color(0xF5A623).setStroke()
    ring.stroke()

    let font = NSFont.systemFont(ofSize: 380, weight: .light)
    let letter = NSAttributedString(string: "S", attributes: [
        .font: font,
        .foregroundColor: color(0xF4F1EC),
    ])
    let box = letter.size()
    letter.draw(at: NSPoint(x: tile.midX - box.width / 2, y: tile.midY - box.height / 2 - font.descender / 2))

    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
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
