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

        static func t(_ l: UInt32, _ la: Double = 1, _ d: UInt32, _ da: Double = 1) -> ThemeToken {
            ThemeToken(light: ThemeShade(l, alpha: la), dark: ThemeShade(d, alpha: da))
        }

        // Surfaces
        public static let page = t(0xF7F7F5, 1, 0x111418, 1)
        public static let surface = t(0xFFFFFF, 1, 0x171B20, 1)
        public static let raised = t(0xEBECEA, 1, 0x22272E, 1)
        public static let sidebar = t(0xEFF0EE, 1, 0x22262C, 1)
        public static let hairline = t(0x121820, 0.10, 0xEEF1F4, 0.10)

        // Text
        public static let text = t(0x141820, 1, 0xEEF1F4, 1)
        public static let textSecondary = t(0x4A5058, 1, 0xB0B8C1, 1)
        public static let textTertiary = t(0x626870, 1, 0x8F99A3, 1)

        // Accent
        public static let accent = t(0x0E6F6A, 1, 0x4FC4BA, 1)
        public static let accentText = t(0x0D6964, 1, 0x5FCDC3, 1)
        /// The selection fill.
        public static let accentTint = t(0xDCEFED, 1, 0x153537, 1)
        public static let onAccent = t(0xFFFFFF, 1, 0x051413, 1)
        public static let kindIcon = t(0x1D7D77, 1, 0x4FC4BA, 1)

        // Waiting on you
        public static let cue = t(0xF5A623, 1, 0xF5A623, 1)
        public static let cueRing = t(0x8A5200, 0.8, 0x000000, 0)
        public static let cueText = t(0x8A5200, 1, 0xF5B74F, 1)

        // State
        public static let positive = t(0x2C7A2F, 1, 0x79CF5F, 1)
        public static let danger = t(0xC4312C, 1, 0xF0666A, 1)
        public static let idle = t(0x9CA1A6, 1, 0x5F6873, 1)
        public static let busy = t(0x6D7A86, 1, 0x8A97A3, 1)
        public static let fill = t(0x121820, 0.065, 0xEEF1F4, 0.11)

        // Diff
        public static let addBackground = t(0x2C7A2F, 0.09, 0x79CF5F, 0.10)
        public static let removeBackground = t(0xC4312C, 0.08, 0xF0666A, 0.10)
        public static let addWord = t(0x2C7A2F, 0.24, 0x79CF5F, 0.26)
        public static let removeWord = t(0xC4312C, 0.22, 0xF0666A, 0.28)

        // Deprecated aliases, removed in Task 15.
        public static let background = surface
        public static let chrome = sidebar
        public static let card = surface
        public static let border = hairline
        public static let borderSubtle = hairline
        public static let accentDim = accentTint
        public static let sidebarSelected = accentTint
        public static let accentWash = accentTint
        public static let green = positive
        public static let greenDim = addBackground
        public static let red = danger
        public static let redDim = removeBackground
        public static let orange = cue
        public static let orangeText = cueText
        public static let textMuted = textSecondary
        public static let textFaint = textTertiary
        public static let textOnAccent = onAccent
        public static let theadBackground = raised
        public static let sectionHeaderBackground = raised
    }

    // Surfaces
    public static let page = Tokens.page.color
    public static let surface = Tokens.surface.color
    public static let raised = Tokens.raised.color
    public static let sidebar = Tokens.sidebar.color
    public static let hairline = Tokens.hairline.color

    // Text
    public static let text = Tokens.text.color
    public static let textSecondary = Tokens.textSecondary.color
    public static let textTertiary = Tokens.textTertiary.color

    // Accent
    public static let accent = Tokens.accent.color
    public static let accentText = Tokens.accentText.color
    public static let accentTint = Tokens.accentTint.color
    public static let onAccent = Tokens.onAccent.color
    public static let kindIcon = Tokens.kindIcon.color

    // Waiting on you
    public static let cue = Tokens.cue.color
    public static let cueRing = Tokens.cueRing.color
    public static let cueText = Tokens.cueText.color

    // State
    public static let positive = Tokens.positive.color
    public static let danger = Tokens.danger.color
    public static let idle = Tokens.idle.color
    public static let busy = Tokens.busy.color
    public static let fill = Tokens.fill.color

    // Diff
    public static let addBackground = Tokens.addBackground.color
    public static let removeBackground = Tokens.removeBackground.color
    public static let addWord = Tokens.addWord.color
    public static let removeWord = Tokens.removeWord.color

    // Deprecated aliases, removed in Task 15.
    public static let background = Tokens.background.color
    public static let chrome = Tokens.chrome.color
    public static let card = Tokens.card.color
    public static let border = Tokens.border.color
    public static let borderSubtle = Tokens.borderSubtle.color
    public static let accentDim = Tokens.accentDim.color
    public static let sidebarSelected = Tokens.sidebarSelected.color
    public static let accentWash = Tokens.accentWash.color
    public static let green = Tokens.green.color
    public static let greenDim = Tokens.greenDim.color
    public static let red = Tokens.red.color
    public static let redDim = Tokens.redDim.color
    public static let orange = Tokens.orange.color
    public static let orangeText = Tokens.orangeText.color
    public static let orangeDim = Tokens.cue.color.opacity(0.12)
    public static let textMuted = Tokens.textMuted.color
    public static let textFaint = Tokens.textFaint.color
    public static let textOnAccent = Tokens.textOnAccent.color
    public static let theadBackground = Tokens.theadBackground.color
    public static let sectionHeaderBackground = Tokens.sectionHeaderBackground.color

    /// The portal's type scale on the system font: sizes 11, 13, 15, 22; regular and medium only.
    /// SF Mono only for paths, commands and ids.
    public enum Font {
        public static let caption = SwiftUI.Font.system(size: 11, weight: .regular)
        public static let captionMedium = SwiftUI.Font.system(size: 11, weight: .medium)
        public static let body = SwiftUI.Font.system(size: 13, weight: .regular)
        public static let bodyMedium = SwiftUI.Font.system(size: 13, weight: .medium)
        public static let heading = SwiftUI.Font.system(size: 15, weight: .medium)
        public static let title = SwiftUI.Font.system(size: 22, weight: .medium)
        public static let mono = SwiftUI.Font.system(size: 12, weight: .regular, design: .monospaced)
        public static let monoSmall = SwiftUI.Font.system(size: 11, weight: .regular, design: .monospaced)

        /// Every size and weight above, so a test can pin them.
        public static let scale: [(size: CGFloat, weight: SwiftUI.Font.Weight)] = [
            (11, .regular), (11, .medium), (13, .regular), (13, .medium), (15, .medium), (22, .medium),
            (12, .regular), (11, .regular),
        ]

        // Old names, mapped onto the scale until Task 15 removes them.
        public static let micro = captionMedium
        public static let meta = body
        public static let small = body
        public static let pill = body
        public static let buttonSm = body
        public static let buttonMd = body
        public static let note = caption
        public static let sectionTitle = heading
        public static let dialogTitle = heading
        public static let pageTitle = title
        public static let stat = title
        public static let pillSymbol = SwiftUI.Font.system(size: 11, weight: .medium)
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
        public static let hairline: CGFloat = 1
        /// Alias of `hairline` until Task 15.
        public static let borderWidth: CGFloat = hairline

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
        public static let wordmarkTracking: CGFloat = -0.3
        public static let pageTitleTracking: CGFloat = 0

        // Rows and groups
        public static let rowHeight: CGFloat = 32
        public static let headerHeight: CGFloat = 28
        public static let sidebarRowHeight: CGFloat = 32
        public static let rowRadius: CGFloat = 6
        public static let groupRadius: CGFloat = 12
        public static let factsWidth: CGFloat = 280
        public static let detailPadding: CGFloat = 28
        public static let detailTop: CGFloat = 12

        // Controls
        public static let buttonHeightMd: CGFloat = 28
        public static let buttonHeightSm: CGFloat = 24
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
        public static let online = Tokens.positive
        /// Local only: a quiet grey ring.
        public static let local = Tokens.idle
        public static let warning = Tokens.cue
        public static let critical = Tokens.danger
        /// The Teams lock.
        public static let teamsFeature = Tokens.idle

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
