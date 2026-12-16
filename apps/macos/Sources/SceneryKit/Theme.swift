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
        public static let critical = "xmark.octagon.fill"
        public static let warning = "exclamationmark.triangle.fill"
        public static let installed = "checkmark"
        /// A removed row's state ("Removed").
        public static let removed = "trash"
        /// An Archive row just added back ("Added back").
        public static let addedBack = "arrow.uturn.backward"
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
        /// The leading dot of a pill that has no symbol.
        public static let pillDot: CGFloat = 6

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

/// One chip tone's colours: a soft pastel fill and a deeper shade of the same hue for the leading mark
/// (and the border under Increase Contrast). Chip text is not tone-coloured: it is `Theme.text`.
public struct ChipShade: Equatable {
    public let fill: ThemeToken
    public let mark: ThemeToken

    public init(fill: ThemeToken, mark: ThemeToken) {
        self.fill = fill
        self.mark = mark
    }
}

extension Theme {
    /// The chip palette, light and dark. One hue per state; text on the fill is at least 4.5:1 and the
    /// mark at least 3:1 in both appearances (checked by `ThemeTests`).
    public enum ChipTokens {
        /// Sky: installed from a catalog.
        public static let installed = ChipShade(fill: ThemeToken(light: ThemeShade(0xD9E6F4), dark: ThemeShade(0x273749)),
            mark: ThemeToken(light: ThemeShade(0x215DA1), dark: ThemeShade(0x85B4EA)))
        /// Orchid: an update is available.
        public static let update = ChipShade(fill: ThemeToken(light: ThemeShade(0xF2DCE5), dark: ThemeShade(0x462A36)),
            mark: ThemeToken(light: ThemeShade(0x972B58), dark: ThemeShade(0xE38CB0)))
        /// Slate: a neutral label or an informational notice.
        public static let info = ChipShade(fill: ThemeToken(light: ThemeShade(0xE1E6EC), dark: ThemeShade(0x31373F)),
            mark: ThemeToken(light: ThemeShade(0x425D80), dark: ThemeShade(0x9DB4D2)))
        /// Clay: cannot be installed here.
        public static let unavailable = ChipShade(fill: ThemeToken(light: ThemeShade(0xEEE4E0), dark: ThemeShade(0x41352F)),
            mark: ThemeToken(light: ThemeShade(0x86523C), dark: ThemeShade(0xD6AB99)))
        /// Rose: the most urgent.
        public static let critical = ChipShade(fill: ThemeToken(light: ThemeShade(0xF6D8DC), dark: ThemeShade(0x4B252A)),
            mark: ThemeToken(light: ThemeShade(0xA71B2E), dark: ThemeShade(0xEF818F)))
        /// Amber: needs a look.
        public static let warning = ChipShade(fill: ThemeToken(light: ThemeShade(0xF8EBD5), dark: ThemeShade(0x4E3E22)),
            mark: ThemeToken(light: ThemeShade(0xB07611), dark: ThemeShade(0xF6C879)))
    }
}

extension Theme {
    /// The list marks' colours, light and dark: muted, each at least 3:1 against the card (checked by `ThemeTests`).
    /// The shape carries the meaning too, so colour is never the only signal.
    public enum MarkTokens {
        /// Online and the filled half of Syncing.
        public static let online = ThemeToken(light: ThemeShade(0x2E8B5F), dark: ThemeShade(0x58C794))
        /// Local only: a quiet grey ring.
        public static let local = ThemeToken(light: ThemeShade(0x7A828E), dark: ThemeShade(0x7D8591))
        public static let warning = ThemeToken(light: ThemeShade(0xB07611), dark: ThemeShade(0xE8B04A))
        public static let critical = ThemeToken(light: ThemeShade(0xC23A43), dark: ThemeShade(0xEE7179))
        /// The Teams lock.
        public static let teamsFeature = ThemeToken(light: ThemeShade(0x6B7380), dark: ThemeShade(0x99A1AD))

        /// The colour token of one mark; nil for no mark.
        public static func token(_ mark: RowMark) -> ThemeToken? {
            switch mark {
            case .online, .syncing: return online
            case .local: return local
            case .warning: return warning
            case .critical: return critical
            case .teamsFeature: return teamsFeature
            case .none: return nil
            }
        }
    }
}

/// What a chip (or notice) is for: one tone per distinct state, named for what it means. Each has its
/// own hue, so no two states look the same; the label always stays, colour never carries state alone.
public enum ChipTone: Equatable, CaseIterable {
    /// Catalog: installed.
    case installed
    /// Catalog: an update is available.
    case update
    /// Neutral label (kind, "Skill") and informational notices.
    case info
    /// Catalog: cannot be installed here (not supported, name in use, contents only).
    case unavailable
    /// Check: critical, and error notices.
    case critical
    /// Check: warning, and caution notices.
    case warning

    public var shade: ChipShade {
        switch self {
        case .installed: return Theme.ChipTokens.installed
        case .update: return Theme.ChipTokens.update
        case .info: return Theme.ChipTokens.info
        case .unavailable: return Theme.ChipTokens.unavailable
        case .critical: return Theme.ChipTokens.critical
        case .warning: return Theme.ChipTokens.warning
        }
    }

    /// The soft pastel fill.
    public var fill: Color { shade.fill.color }

    /// The deeper shade of the hue: the leading mark, an icon, and the border under Increase Contrast.
    public var mark: Color { shade.mark.color }

    /// Critical is the warm rose, a warning amber. "No findings" and "not checked" are
    /// neutral, never a colour that claims the tool is fine.
    public init(for tone: CheckTone) {
        switch tone {
        case .critical: self = .critical
        case .warning: self = .warning
        case .neutral, .muted: self = .info
        }
    }

    /// A failing check is critical or a warning; no findings and "not checked" are neutral.
    public init(for verdict: CheckVerdict) {
        switch verdict {
        case .fail(.critical): self = .critical
        case .fail(.warning): self = .warning
        case .none, .notChecked: self = .info
        }
    }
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
