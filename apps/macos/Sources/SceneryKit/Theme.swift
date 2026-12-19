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
    public var color: Color { Color(nsColor: nsColor) }

    /// The same colour for AppKit views (the tool table draws with it).
    public var nsColor: NSColor {
        let light = self.light.nsColor
        let dark = self.dark.nsColor
        return NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
        }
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
        /// Dark text on an amber fill (the toolbar bell's count), the same in both appearances.
        public static let onCue = same(0x2B1A00)

        // State
        public static let positive = t(0x2C7A2F, 1, 0x79CF5F, 1)
        public static let danger = t(0xC4312C, 1, 0xF0666A, 1)
        public static let idle = t(0x9CA1A6, 1, 0x5F6873, 1)
        public static let busy = t(0x6D7A86, 1, 0x8A97A3, 1)
        /// The outline of a hollow control or mark.
        public static let controlEdge = t(0x848A90, 1, 0x6D7681, 1)
        public static let fill = t(0x121820, 0.065, 0xEEF1F4, 0.11)
        /// The table row under the pointer: a faint neutral tint, clearly weaker than the selection fill.
        public static let rowHover = t(0x121820, 0.045, 0xEEF1F4, 0.06)

        // Diff
        public static let addBackground = t(0x2C7A2F, 0.09, 0x79CF5F, 0.10)
        public static let removeBackground = t(0xC4312C, 0.08, 0xF0666A, 0.10)
        public static let addWord = t(0x2C7A2F, 0.24, 0x79CF5F, 0.26)
        public static let removeWord = t(0xC4312C, 0.22, 0xF0666A, 0.28)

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
    public static let onCue = Tokens.onCue.color

    // State
    public static let positive = Tokens.positive.color
    public static let danger = Tokens.danger.color
    public static let idle = Tokens.idle.color
    public static let busy = Tokens.busy.color
    public static let controlEdge = Tokens.controlEdge.color
    public static let fill = Tokens.fill.color
    public static let rowHover = Tokens.rowHover.color

    // Diff
    public static let addBackground = Tokens.addBackground.color
    public static let removeBackground = Tokens.removeBackground.color
    public static let addWord = Tokens.addWord.color
    public static let removeWord = Tokens.removeWord.color


    /// The portal's type scale plus one point, by owner decision (2026-12-18), on the system font:
    /// sizes 12, 14, 16, 24; regular and medium only. SF Mono only for paths, commands and ids.
    /// Every size the app sets goes through here (`NS` for AppKit); nothing else carries a literal size.
    public enum Font {
        public enum Size {
            public static let caption: CGFloat = 12
            public static let body: CGFloat = 14
            public static let heading: CGFloat = 16
            public static let title: CGFloat = 24
            public static let mono: CGFloat = 13
            public static let monoSmall: CGFloat = 12
            /// The sidebar count (one point above caption, as before).
            public static let count: CGFloat = 13
        }

        public static let caption = SwiftUI.Font.system(size: Size.caption, weight: .regular)
        public static let captionMedium = SwiftUI.Font.system(size: Size.caption, weight: .medium)
        public static let body = SwiftUI.Font.system(size: Size.body, weight: .regular)
        public static let bodyMedium = SwiftUI.Font.system(size: Size.body, weight: .medium)
        public static let heading = SwiftUI.Font.system(size: Size.heading, weight: .medium)
        public static let title = SwiftUI.Font.system(size: Size.title, weight: .medium)
        public static let mono = SwiftUI.Font.system(size: Size.mono, weight: .regular, design: .monospaced)
        public static let monoSmall = SwiftUI.Font.system(size: Size.monoSmall, weight: .regular, design: .monospaced)

        /// Every size and weight above, so a test can pin them.
        public static let scale: [(size: CGFloat, weight: SwiftUI.Font.Weight)] = [
            (12, .regular), (12, .medium), (14, .regular), (14, .medium), (16, .medium), (24, .medium),
            (13, .regular),
        ]

        /// The same scale for AppKit views.
        public enum NS {
            public static let caption = NSFont.systemFont(ofSize: Size.caption, weight: .regular)
            public static let captionMedium = NSFont.systemFont(ofSize: Size.caption, weight: .medium)
            public static let body = NSFont.systemFont(ofSize: Size.body, weight: .regular)
            public static let bodyMedium = NSFont.systemFont(ofSize: Size.body, weight: .medium)
            public static let bodySemibold = NSFont.systemFont(ofSize: Size.body, weight: .semibold)
            public static let countDigits = NSFont.monospacedDigitSystemFont(ofSize: Size.count, weight: .regular)
        }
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

        // Borders
        /// Table-header, grouped-row and diff dividers.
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
        public static let pageTitleTracking: CGFloat = 0

        // Rows and groups
        public static let rowHeight: CGFloat = 40
        public static let headerHeight: CGFloat = 28
        public static let sidebarRowHeight: CGFloat = 32
        public static let rowRadius: CGFloat = 6
        public static let groupRadius: CGFloat = 12
        public static let factsWidth: CGFloat = 300
        public static let detailPadding: CGFloat = 28
        public static let detailTop: CGFloat = 12

        // Controls
        public static let buttonHeightMd: CGFloat = 36
        public static let buttonHeightSm: CGFloat = 30

        // Account footer (bottom of the sidebar)
        public static let footerPadding: CGFloat = 9
        public static let footerRowHeight: CGFloat = 44
        public static let footerIcon: CGFloat = 22
        public static let disabledOpacity: Double = 0.5
    }
}

extension Theme {
    /// The list marks' colours, light and dark: each at least 3:1 against the surface where its edge is drawn (checked by `RowMarkTests`).
    /// The shape carries the meaning too, so colour is never the only signal.
    public enum MarkTokens {
        /// Online and the filled half of Syncing.
        public static let online = Tokens.positive
        /// Local only: a quiet grey ring.
        public static let local = Tokens.controlEdge
        public static let warning = Tokens.cue
        /// The warning mark's outline in light mode (the fill is `cue`).
        public static let warningEdge = Tokens.cueRing
        public static let critical = Tokens.danger
        /// The Teams lock.
        public static let teamsFeature = Tokens.controlEdge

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
