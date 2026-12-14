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

    @Test func surface_and_border_tokens_match_the_table() {
        typealias T = Theme.Tokens
        expect(T.background, 0xFFFFFF, 0x000000)
        expect(T.chrome, 0xFAFAFA, 0x0A0A0A)
        expect(T.card, 0xFFFFFF, 0x111111)
        expect(T.border, 0xE5E7EB, 0x222222)
        expect(T.borderSubtle, 0x000000, 0.04, 0xFFFFFF, 0.06)
        expect(T.theadBackground, 0xF8FAFC, 1, 0x0A0A0A, 0.5)
        expect(T.sectionHeaderBackground, 0xF1F5F9, 0x1A1A1A)
    }

    @Test func colour_tokens_match_the_table() {
        typealias T = Theme.Tokens
        expect(T.accent, 0x2563EB, 0x0070F3)
        expect(T.accentDim, 0x2563EB, 0.08, 0x0070F3, 0.12)
        expect(T.accentWash, 0x2563EB, 0.04, 0x0070F3, 0.04)
        expect(T.sidebarSelected, 0x2563EB, 0.14, 0x0070F3, 0.28)
        expect(T.green, 0x059669, 0x50E3C2)
        expect(T.greenDim, 0x059669, 0.10, 0x50E3C2, 0.12)
        expect(T.red, 0xDC2626, 0xFF4444)
        expect(T.redDim, 0xDC2626, 0.10, 0xFF4444, 0.12)
        expect(T.orange, 0xD97706, 0xF5A623)
        expect(T.orangeText, 0xB45309, 0xF5A623)
        expect(T.orangeDim, 0xD97706, 0.10, 0xF5A623, 0.12)
    }

    @Test func text_tokens_match_the_table() {
        typealias T = Theme.Tokens
        expect(T.text, 0x0F172A, 0xFAFAFA)
        expect(T.textMuted, 0x475569, 0xAAAAAA)
        expect(T.textFaint, 0x94A3B8, 0x777777)
        expect(T.textOnAccent, 0xFFFFFF, 0xFFFFFF)
    }

    @Test func metrics_match_the_table() {
        #expect(Theme.Metric.control == 4)
        #expect(Theme.Metric.pillHeight == 24 && Theme.Metric.pillRadius == Theme.Metric.pillHeight / 2)
        #expect(Theme.Metric.pillHorizontal == 10 && Theme.Metric.pillSymbolSpacing == 4)
        #expect(Theme.Metric.input == 6 && Theme.Metric.card == 8)
        #expect(Theme.Metric.borderWidth == 2 && Theme.Metric.hairline == 1)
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

    @Test func no_two_tones_share_a_fill_or_a_mark() {
        for dark in [false, true] {
            let fills = ChipTone.allCases.map { $0.shade.fill.shade(dark: dark).hex }
            let marks = ChipTone.allCases.map { $0.shade.mark.shade(dark: dark).hex }
            #expect(Set(fills).count == fills.count)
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
                #expect(ratio(mark.hex, fill.hex) >= 3, "\(tone) mark \(dark)")
            }
        }
    }
}
