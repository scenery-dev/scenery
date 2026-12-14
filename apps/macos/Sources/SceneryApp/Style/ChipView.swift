import SceneryKit
import SwiftUI

/// A status pill: neutral sentence-case text on a soft pastel capsule, with a leading mark in a deeper
/// shade of the tone's hue: the status's SF Symbol, or a small dot when it has none. No border, except a
/// hairline in the mark's colour under Increase Contrast. Same height, radius, font size and padding as `ScnButtonStyle(.pill)`, so a
/// column of pills and row actions reads as one rhythm; a label that wraps becomes a rounded rectangle.
struct ChipView: View {
    let text: String
    let tone: ChipTone
    let symbol: String?
    let lines: Int
    let accessibilityText: String?
    @Environment(\.colorSchemeContrast) private var contrast

    init(text: String, tone: ChipTone, symbol: String? = nil, lines: Int = 1, accessibilityText: String? = nil) {
        self.accessibilityText = accessibilityText
        self.text = text
        self.tone = tone
        self.symbol = symbol
        self.lines = lines
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.pillRadius, style: .continuous)
        HStack(spacing: Theme.Metric.pillSymbolSpacing) {
            if let symbol {
                Image(systemName: symbol)
                    .font(Theme.Font.pillSymbol)
                    .foregroundColor(tone.mark)
                    .accessibilityHidden(true)
            } else {
                Circle()
                    .fill(tone.mark)
                    .frame(width: Theme.Metric.pillDot, height: Theme.Metric.pillDot)
                    .accessibilityHidden(true)
            }
            Text(Self.sentenceCase(text))
                .font(Theme.Font.pill)
                .lineLimit(lines)
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundColor(Theme.text)
        .padding(.vertical, 4)
        .padding(.horizontal, Theme.Metric.pillHorizontal)
        .frame(minHeight: Theme.Metric.pillHeight)
        .background(shape.fill(tone.fill))
        .overlay(shape.strokeBorder(tone.mark, lineWidth: Theme.Metric.hairline)
            .opacity(contrast == .increased ? 1 : 0))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibilityText ?? text)
    }

    /// Only the first letter is raised ("disabled in Claude Code" -> "Disabled in Claude Code"); the wording stays.
    static func sentenceCase(_ text: String) -> String { text.prefix(1).uppercased() + text.dropFirst() }
}

/// A check result in a sheet: a short severity pill (critical or warning only, none for
/// "no findings" or "not checked") and the check sentence as ordinary text, up to three lines.
struct CheckCell: View {
    let text: String
    let tone: CheckTone
    /// Sheets cap the sentence; the results table lets rows grow (`nil`).
    var lines: Int? = 3

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let chip {
                ChipView(text: chip.text, tone: chip.tone, symbol: chip.symbol)
            }
            Text(text)
                .font(Theme.Font.meta)
                .foregroundColor(tone == .critical || tone == .warning ? Theme.text : Theme.textMuted)
                .lineLimit(lines)
                .fixedSize(horizontal: false, vertical: true)
        }
        .help(text)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(chip.map { "\($0.text): \(text)" } ?? text)
    }

    private var chip: (text: String, tone: ChipTone, symbol: String)? {
        switch tone {
        case .critical: return (Copy.text(.checkChipCritical), .critical, Theme.Symbol.critical)
        case .warning: return (Copy.text(.checkChipWarning), .warning, Theme.Symbol.warning)
        case .neutral, .muted: return nil
        }
    }
}
