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

    @Test func check_tones_map_to_chip_tones_and_never_to_green() {
        #expect(ChipTone(for: CheckTone.critical) == .red)
        #expect(ChipTone(for: CheckTone.warning) == .orange)
        #expect(ChipTone(for: CheckTone.neutral) == .gray)
        #expect(ChipTone(for: CheckTone.muted) == .gray)
        for tone in [CheckTone.neutral, .warning, .critical, .muted] {
            #expect(ChipTone(for: tone) != .green)
        }
    }

    @Test func row_states_map_to_chip_tones_and_never_to_green() {
        #expect(ChipTone(for: RowChipState.managed) == .blue)
        #expect(ChipTone(for: RowChipState.off) == .gray)
        #expect(ChipTone(for: RowChipState.conflict) == .orange)
        #expect(ChipTone(for: RowChipState.teamsFeature) == .blue)
        for state in RowChipState.allCases { #expect(ChipTone(for: state) != .green) }
    }
}
