import SwiftUI

/// The Scenery design tokens (`context/scenery_design_guide/tokens.css`),
/// dark only. SF Pro and SF Mono stand in for Inter and JetBrains Mono.
public enum Theme {
    // Surfaces
    public static let background = Color(hex: 0x05070C)
    public static let panel = Color(hex: 0x0A0C12)
    public static let card = Color(hex: 0x0E1118)

    // Text
    public static let text = Color(hex: 0xF4F1EC)
    public static let textSecondary = Color(hex: 0xD9D4CC)
    public static let textSupporting = Color(hex: 0xA9A39A)
    public static let textCaption = Color(hex: 0x8A8A8A)

    /// Active state and primary button hover; the only accent.
    public static let accent = Color(hex: 0xF5A623)
    /// Critical findings and destructive confirms only.
    public static let critical = Color(hex: 0xEF4444)
    public static let divider = Color.white.opacity(0.08)

    // Radii
    public static let radiusPill: CGFloat = 999
    public static let radiusPanel: CGFloat = 8
    public static let radiusCard: CGFloat = 6
    public static let radiusTag: CGFloat = 4

    public static func heading(_ size: CGFloat) -> Font {
        .system(size: size, weight: .light)
    }

    public static let body = Font.system(size: 15, weight: .regular)
    public static let bodyLarge = Font.system(size: 17, weight: .regular)
    public static let small = Font.system(size: 14, weight: .regular)
    /// Numbers, paths, timestamps and status only.
    public static let mono = Font.system(size: 12, design: .monospaced)
}

extension Color {
    init(hex: UInt32) {
        self.init(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255,
            opacity: 1)
    }
}
