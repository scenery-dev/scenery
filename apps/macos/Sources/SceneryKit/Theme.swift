import AppKit
import SwiftUI

/// One colour in one appearance: an sRGB hex value and an alpha.
public struct ThemeShade: Equatable {
    public let hex: UInt32
    public let alpha: Double

    public init(_ hex: UInt32, alpha: Double = 1) {
        self.hex = hex
        self.alpha = alpha
    }

    var nsColor: NSColor {
        NSColor(
            srgbRed: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255, alpha: CGFloat(alpha))
    }
}

/// A colour that follows the system appearance. The light and dark values
/// are public so tests can check them against the design table.
public struct ThemeToken: Equatable {
    public let light: ThemeShade
    public let dark: ThemeShade

    public init(light: ThemeShade, dark: ThemeShade) {
        self.light = light
        self.dark = dark
    }

    public func shade(dark isDark: Bool) -> ThemeShade { isDark ? dark : light }

    /// Resolved when drawn, so it switches with the window's appearance.
    public var color: Color {
        let light = self.light.nsColor
        let dark = self.dark.nsColor
        return Color(nsColor: NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
        })
    }
}

/// The Scenery design tokens, taken from the web portal (`main.css`), in
/// light and dark. System font (SF Pro) with the portal's sizes and weights.
public enum Theme {
    /// The token values, light and dark.
    public enum Tokens {
        static func same(_ hex: UInt32) -> ThemeToken { ThemeToken(light: ThemeShade(hex), dark: ThemeShade(hex)) }

        public static let background = ThemeToken(light: ThemeShade(0xFFFFFF), dark: ThemeShade(0x000000))
        public static let chrome = ThemeToken(light: ThemeShade(0xFAFAFA), dark: ThemeShade(0x0A0A0A))
        public static let card = ThemeToken(light: ThemeShade(0xFFFFFF), dark: ThemeShade(0x111111))
        public static let border = ThemeToken(light: ThemeShade(0xE5E7EB), dark: ThemeShade(0x222222))
        public static let borderSubtle = ThemeToken(
            light: ThemeShade(0x000000, alpha: 0.04), dark: ThemeShade(0xFFFFFF, alpha: 0.06))
        public static let accent = ThemeToken(light: ThemeShade(0x2563EB), dark: ThemeShade(0x0070F3))
        public static let accentDim = ThemeToken(
            light: ThemeShade(0x2563EB, alpha: 0.08), dark: ThemeShade(0x0070F3, alpha: 0.12))
        /// The selected sidebar row.
        public static let sidebarSelected = ThemeToken(
            light: ThemeShade(0x2563EB, alpha: 0.14), dark: ThemeShade(0x0070F3, alpha: 0.28))
        public static let accentWash = ThemeToken(
            light: ThemeShade(0x2563EB, alpha: 0.04), dark: ThemeShade(0x0070F3, alpha: 0.04))
        public static let green = ThemeToken(light: ThemeShade(0x059669), dark: ThemeShade(0x50E3C2))
        public static let greenDim = ThemeToken(
            light: ThemeShade(0x059669, alpha: 0.10), dark: ThemeShade(0x50E3C2, alpha: 0.12))
        public static let red = ThemeToken(light: ThemeShade(0xDC2626), dark: ThemeShade(0xFF4444))
        public static let redDim = ThemeToken(
            light: ThemeShade(0xDC2626, alpha: 0.10), dark: ThemeShade(0xFF4444, alpha: 0.12))
        public static let orange = ThemeToken(light: ThemeShade(0xD97706), dark: ThemeShade(0xF5A623))
        /// Orange as text: darker in light mode for contrast on the tinted fill.
        public static let orangeText = ThemeToken(light: ThemeShade(0xB45309), dark: ThemeShade(0xF5A623))
        public static let orangeDim = ThemeToken(
            light: ThemeShade(0xD97706, alpha: 0.10), dark: ThemeShade(0xF5A623, alpha: 0.12))
        /// A neutral (gray) pill's fill: visible without a border in both appearances.
        public static let neutralDim = ThemeToken(
            light: ThemeShade(0x475569, alpha: 0.10), dark: ThemeShade(0xFFFFFF, alpha: 0.10))
        public static let text = ThemeToken(light: ThemeShade(0x0F172A), dark: ThemeShade(0xFAFAFA))
        public static let textMuted = ThemeToken(light: ThemeShade(0x475569), dark: ThemeShade(0xAAAAAA))
        public static let textFaint = ThemeToken(light: ThemeShade(0x94A3B8), dark: ThemeShade(0x777777))
        public static let textOnAccent = ThemeToken(light: ThemeShade(0xFFFFFF), dark: ThemeShade(0xFFFFFF))
        public static let theadBackground = ThemeToken(
            light: ThemeShade(0xF8FAFC), dark: ThemeShade(0x0A0A0A, alpha: 0.5))
        public static let sectionHeaderBackground = ThemeToken(light: ThemeShade(0xF1F5F9), dark: ThemeShade(0x1A1A1A))
    }

    // Surfaces
    public static let background = Tokens.background.color
    /// Sidebar and bars.
    public static let chrome = Tokens.chrome.color
    public static let card = Tokens.card.color
    public static let border = Tokens.border.color
    public static let borderSubtle = Tokens.borderSubtle.color

    // Colours
    public static let accent = Tokens.accent.color
    public static let accentDim = Tokens.accentDim.color
    public static let sidebarSelected = Tokens.sidebarSelected.color
    public static let accentWash = Tokens.accentWash.color
    public static let green = Tokens.green.color
    public static let greenDim = Tokens.greenDim.color
    public static let red = Tokens.red.color
    public static let redDim = Tokens.redDim.color
    public static let orange = Tokens.orange.color
    public static let orangeText = Tokens.orangeText.color
    public static let orangeDim = Tokens.orangeDim.color
    public static let neutralDim = Tokens.neutralDim.color

    // Text
    public static let text = Tokens.text.color
    public static let textMuted = Tokens.textMuted.color
    public static let textFaint = Tokens.textFaint.color
    public static let textOnAccent = Tokens.textOnAccent.color

    // Tables
    public static let theadBackground = Tokens.theadBackground.color
    public static let sectionHeaderBackground = Tokens.sectionHeaderBackground.color

    /// The portal's type scale on the system font. SF Mono only for paths,
    /// hashes and ids.
    public enum Font {
        /// Uppercase labels; pair with `Theme.Metric.microTracking`.
        public static let micro = SwiftUI.Font.system(size: 12, weight: .semibold)
        public static let meta = SwiftUI.Font.system(size: 13, weight: .regular)
        public static let small = SwiftUI.Font.system(size: 14, weight: .regular)
        public static let body = SwiftUI.Font.system(size: 15, weight: .regular)
        public static let sectionTitle = SwiftUI.Font.system(size: 18, weight: .bold)
        public static let dialogTitle = SwiftUI.Font.system(size: 20, weight: .heavy)
        public static let pageTitle = SwiftUI.Font.system(size: 28, weight: .regular)
        public static let stat = SwiftUI.Font.system(size: 24, weight: .semibold)
        /// Footnotes and small captions.
        public static let note = SwiftUI.Font.system(size: 12, weight: .regular)
        public static let mono = SwiftUI.Font.system(size: 12, design: .monospaced)
        /// Button label sizes.
        public static let buttonMd = SwiftUI.Font.system(size: 14, weight: .semibold)
        public static let buttonSm = SwiftUI.Font.system(size: 13, weight: .semibold)
        /// Status pills and the row actions beside them (one family, one size).
        public static let pill = SwiftUI.Font.system(size: 12, weight: .medium)
        /// The small leading symbol in a status pill.
        public static let pillSymbol = SwiftUI.Font.system(size: 10, weight: .semibold)
    }

    /// SF Symbols that carry a status's meaning in its pill (all on macOS 11+).
    public enum Symbol {
        /// Teams: managed and available on the portal.
        public static let portal = "cloud.fill"
        /// Teams: only available on this Mac.
        public static let local = "laptopcomputer"
        /// Teams: a copy that is off (by the user or held by Scenery).
        public static let disabled = "pause.circle.fill"
        public static let critical = "xmark.octagon.fill"
        public static let warning = "exclamationmark.triangle.fill"
        public static let installed = "checkmark"
    }

    public enum Metric {
        // Radii
        public static let control: CGFloat = 4
        public static let input: CGFloat = 6
        public static let card: CGFloat = 8

        // Pills: status pills and row actions share one shape so a column reads as one rhythm.
        public static let pillHeight: CGFloat = 24
        /// Half the height: a capsule on one line, a rounded rectangle when a label wraps.
        public static let pillRadius: CGFloat = 12
        public static let pillHorizontal: CGFloat = 10
        public static let pillSymbolSpacing: CGFloat = 4

        // Borders
        /// Cards, tables, inputs and sheets.
        public static let borderWidth: CGFloat = 2
        /// Inner dividers, and pill borders under Increase Contrast.
        public static let hairline: CGFloat = 1

        // Spacing
        public static let pagePadding: CGFloat = 32
        public static let cellVertical: CGFloat = 8
        public static let cellHorizontal: CGFloat = 16
        public static let cardVertical: CGFloat = 16
        public static let cardHorizontal: CGFloat = 18
        public static let gapSmall: CGFloat = 8
        public static let gapMedium: CGFloat = 12
        public static let gapLarge: CGFloat = 16
        public static let headerBottom: CGFloat = 24

        // Type
        public static let microTracking: CGFloat = 0.7
        public static let wordmarkTracking: CGFloat = -0.3
        public static let pageTitleTracking: CGFloat = -0.5

        // Controls
        public static let buttonHeightMd: CGFloat = 36
        public static let buttonHeightSm: CGFloat = 30
        public static let disabledOpacity: Double = 0.5
    }
}

/// The colour family of a chip or notice.
public enum ChipTone: Equatable, CaseIterable {
    case green, orange, red, blue, gray

    public var foreground: Color {
        switch self {
        case .green: return Theme.green
        case .orange: return Theme.orangeText
        case .red: return Theme.red
        case .blue: return Theme.accent
        case .gray: return Theme.textMuted
        }
    }

    /// The pill's border under Increase Contrast: the tone's own colour (orange keeps its lighter border).
    public var stroke: Color { self == .orange ? Theme.orange : foreground }

    public var fill: Color {
        switch self {
        case .green: return Theme.greenDim
        case .orange: return Theme.orangeDim
        case .red: return Theme.redDim
        case .blue: return Theme.accentDim
        case .gray: return Theme.borderSubtle
        }
    }

    /// A status pill's fill (it has no border): gray gets a fill strong enough to read alone.
    public var pillFill: Color { self == .gray ? Theme.neutralDim : fill }

    /// Critical is red, a warning orange. "No findings" and "not checked" are
    /// gray, never green: the app does not claim a tool is fine.
    public init(for tone: CheckTone) {
        switch tone {
        case .critical: self = .red
        case .warning: self = .orange
        case .neutral, .muted: self = .gray
        }
    }

    /// A failing check is red (critical) or orange (warning); no findings and "not
    /// checked" are gray. Never green.
    public init(for verdict: CheckVerdict) {
        switch verdict {
        case .fail(.critical): self = .red
        case .fail(.warning): self = .orange
        case .none, .notChecked: self = .gray
        }
    }

    public init(for state: RowChipState) {
        switch state {
        case .managed, .teamsFeature: self = .blue
        case .off: self = .gray
        case .conflict: self = .orange
        }
    }
}

/// The row states that get a chip of their own.
public enum RowChipState: Equatable, CaseIterable {
    case managed, off, conflict, teamsFeature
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
