import Foundation
import SceneryKit
import Testing

struct ThemeTests {
    private func expect(_ t: ThemeToken, _ light: UInt32, _ dark: UInt32) {
        #expect(t.light == ThemeShade(light))
        #expect(t.dark == ThemeShade(dark))
    }

    private func expect(_ t: ThemeToken, _ light: UInt32, _ lightAlpha: Double, _ dark: UInt32, _ darkAlpha: Double) {
        #expect(t.light == ThemeShade(light, alpha: lightAlpha))
        #expect(t.dark == ThemeShade(dark, alpha: darkAlpha))
    }

    @Test func portalTokens() {
        typealias T = Theme.Tokens
        expect(T.page, 0xF7F7F5, 0x111418)
        expect(T.surface, 0xFFFFFF, 0x171B20)
        expect(T.raised, 0xEBECEA, 0x22272E)
        expect(T.sidebar, 0xEFF0EE, 0x22262C)
        expect(T.hairline, 0x121820, 0.10, 0xEEF1F4, 0.10)
        expect(T.text, 0x141820, 0xEEF1F4)
        expect(T.textSecondary, 0x4A5058, 0xB0B8C1)
        expect(T.textTertiary, 0x626870, 0x8F99A3)
        expect(T.accent, 0x0E6F6A, 0x4FC4BA)
        expect(T.accentText, 0x0D6964, 0x5FCDC3)
        expect(T.accentTint, 0xDCEFED, 0x153537)
        expect(T.onAccent, 0xFFFFFF, 0x051413)
        expect(T.kindIcon, 0x1D7D77, 0x4FC4BA)
        expect(T.cue, 0xF5A623, 0xF5A623)
        expect(T.cueRing, 0x8A5200, 0.8, 0x000000, 0)
        expect(T.cueText, 0x8A5200, 0xF5B74F)
        expect(T.positive, 0x2C7A2F, 0x79CF5F)
        expect(T.danger, 0xC4312C, 0xF0666A)
        expect(T.idle, 0x9CA1A6, 0x5F6873)
        expect(T.busy, 0x6D7A86, 0x8A97A3)
        expect(T.fill, 0x121820, 0.065, 0xEEF1F4, 0.11)
        expect(T.addBackground, 0x2C7A2F, 0.09, 0x79CF5F, 0.10)
        expect(T.removeBackground, 0xC4312C, 0.08, 0xF0666A, 0.10)
        expect(T.addWord, 0x2C7A2F, 0.24, 0x79CF5F, 0.26)
        expect(T.removeWord, 0xC4312C, 0.22, 0xF0666A, 0.28)
    }

    private func luminance(_ hex: UInt32) -> Double {
        func c(_ v: UInt32) -> Double {
            let x = Double(v & 0xFF) / 255
            return x <= 0.03928 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * c(hex >> 16) + 0.7152 * c(hex >> 8) + 0.0722 * c(hex)
    }

    func contrastRatio(_ a: UInt32, _ b: UInt32) -> Double {
        let (hi, lo) = (max(luminance(a), luminance(b)), min(luminance(a), luminance(b)))
        return (hi + 0.05) / (lo + 0.05)
    }

    @Test func textContrast() {
        typealias T = Theme.Tokens
        let texts: [(String, ThemeToken, Bool)] = [
            ("text", T.text, false), ("textSecondary", T.textSecondary, false),
            ("textTertiary", T.textTertiary, false), ("accentText", T.accentText, false),
            ("cueText", T.cueText, false), ("danger", T.danger, false), ("positive", T.positive, false),
        ]
        for dark in [false, true] {
            for (name, token, lightOnly) in texts where !(lightOnly && dark) {
                for bg in [T.surface, T.page] {
                    let r = contrastRatio(token.shade(dark: dark).hex, bg.shade(dark: dark).hex)
                    #expect(r >= 4.5, "\(name) dark \(dark) ratio \(r)")
                }
            }
        }
    }

    /// Text sits on the diff tints (the line tint, and the stronger tint on the changed words) over the surface.
    @Test func diffTextContrast() {
        typealias T = Theme.Tokens
        func over(_ tint: ThemeShade, _ base: UInt32) -> UInt32 {
            func channel(_ shift: UInt32) -> UInt32 {
                let t = Double((tint.hex >> shift) & 0xFF), b = Double((base >> shift) & 0xFF)
                return UInt32((t * tint.alpha + b * (1 - tint.alpha)).rounded())
            }
            return channel(16) << 16 | channel(8) << 8 | channel(0)
        }
        for dark in [false, true] {
            let surface = T.surface.shade(dark: dark).hex
            let text = T.text.shade(dark: dark).hex
            for (name, token) in [("addBackground", T.addBackground), ("removeBackground", T.removeBackground),
                                  ("addWord", T.addWord), ("removeWord", T.removeWord)] {
                let r = contrastRatio(text, over(token.shade(dark: dark), surface))
                #expect(r >= 4.5, "text on \(name) dark \(dark) ratio \(r)")
            }
            // The gutter signs are text too: on the line tint they must read.
            for (name, sign, tint) in [("positive", T.positive, T.addBackground), ("danger", T.danger, T.removeBackground)] {
                let r = contrastRatio(sign.shade(dark: dark).hex, over(tint.shade(dark: dark), surface))
                #expect(r >= 4.5, "\(name) sign on its tint dark \(dark) ratio \(r)")
            }
        }
    }

    @Test func fontWeightsAreRegularOrMedium() {
        #expect(!Theme.Font.scale.isEmpty)
        for entry in Theme.Font.scale {
            #expect([11, 12, 13, 15, 22].contains(entry.size), "size \(entry.size)")
            #expect(entry.weight == .regular || entry.weight == .medium)
        }
    }

    @Test func metrics_match_the_table() {
        #expect(Theme.Metric.control == 4)
        #expect(Theme.Metric.pillHeight == 24 && Theme.Metric.pillRadius == Theme.Metric.pillHeight / 2)
        #expect(Theme.Metric.pillHorizontal == 10 && Theme.Metric.pillSymbolSpacing == 4)
        #expect(Theme.Metric.input == 6 && Theme.Metric.card == 8)
        #expect(Theme.Metric.borderWidth == 1 && Theme.Metric.hairline == 1)
        #expect(Theme.Metric.rowHeight == 32 && Theme.Metric.headerHeight == 28 && Theme.Metric.rowRadius == 6)
        #expect(Theme.Metric.groupRadius == 12 && Theme.Metric.factsWidth == 280 && Theme.Metric.pageTitleTracking == 0)
        #expect(Theme.Metric.pagePadding == 32 && Theme.Metric.headerBottom == 24)
    }

    @Test func check_tones_map_to_chip_tones() {
        #expect(ChipTone(for: CheckTone.critical) == .critical)
        #expect(ChipTone(for: CheckTone.warning) == .warning)
        #expect(ChipTone(for: CheckTone.neutral) == .info)
        #expect(ChipTone(for: CheckTone.muted) == .info)
        #expect(ChipTone(for: CheckVerdict.fail(.critical)) == .critical)
        #expect(ChipTone(for: CheckVerdict.fail(.warning)) == .warning)
        #expect(ChipTone(for: CheckVerdict.none) == .info && ChipTone(for: CheckVerdict.notChecked) == .info)
    }

    /// Every chip tone the app still shows, each with its own colours.
    @Test func every_chip_tone_is_its_own() {
        let states: [(String, ChipTone)] = [
            ("installed", .installed), ("update", .update), ("kind", .info), ("unavailable", .unavailable),
            ("critical", ChipTone(for: CheckTone.critical)), ("warning", ChipTone(for: CheckTone.warning)),
        ]
        #expect(Set(states.map { "\($0.1)" }).count == states.count)
        #expect(Set(states.map { "\($0.1)" }).count == ChipTone.allCases.count)
    }

    @Test func no_two_tones_share_a_mark() {
        for dark in [false, true] {
            let marks = ChipTone.allCases.map { $0.shade.mark.shade(dark: dark).hex }
            #expect(Set(marks).count == marks.count)
        }
    }

    @Test func chip_text_and_marks_are_readable_in_both_appearances() {
        func lum(_ hex: UInt32) -> Double {
            func c(_ v: UInt32) -> Double {
                let x = Double(v & 0xFF) / 255
                return x <= 0.03928 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4)
            }
            return 0.2126 * c(hex >> 16) + 0.7152 * c(hex >> 8) + 0.0722 * c(hex)
        }
        func ratio(_ a: UInt32, _ b: UInt32) -> Double {
            let (hi, lo) = (max(lum(a), lum(b)), min(lum(a), lum(b)))
            return (hi + 0.05) / (lo + 0.05)
        }
        for dark in [false, true] {
            let text = Theme.Tokens.text.shade(dark: dark).hex
            for tone in ChipTone.allCases {
                let fill = tone.shade.fill.shade(dark: dark)
                let mark = tone.shade.mark.shade(dark: dark)
                #expect(fill.alpha == 1 && mark.alpha == 1)
                #expect(ratio(text, fill.hex) >= 4.5, "\(tone) text \(dark)")
                // The mark is a dot beside the word, never the only signal.
                #expect(ratio(mark.hex, fill.hex) >= 1.5, "\(tone) mark \(dark)")
            }
        }
    }
}
