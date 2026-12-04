import SceneryKit
import SwiftUI

/// A small uppercase status label with a tone-coloured border and fill.
struct ChipView: View {
    let text: String
    let tone: ChipTone
    let lines: Int
    let accessibilityText: String?
    @Environment(\.colorSchemeContrast) private var contrast

    init(text: String, tone: ChipTone, lines: Int = 1, accessibilityText: String? = nil) {
        self.accessibilityText = accessibilityText
        self.text = text
        self.tone = tone
        self.lines = lines
    }

    var body: some View {
        Text(text.uppercased())
            .font(Theme.Font.micro)
            .kerning(Theme.Metric.microTracking)
            .foregroundColor(tone.foreground)
            .lineLimit(lines)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.vertical, 1)
            .padding(.horizontal, 7)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.chip).fill(tone.fill))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.chip)
                .stroke(tone == .gray ? (contrast == .increased ? Theme.textMuted : Theme.border) : tone.stroke, lineWidth: Theme.Metric.hairline))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(accessibilityText ?? text)
    }
}

/// The Check column's content: a short severity chip (red or orange only,
/// none for "no findings" or "not checked") and the existing check sentence
/// as ordinary text under the chip's side, up to three lines in sheets.
struct CheckCell: View {
    let text: String
    let tone: CheckTone
    /// Sheets cap the sentence; the results table lets rows grow (`nil`).
    var lines: Int? = 3

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let chip {
                ChipView(text: chip.text, tone: chip.tone)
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

    private var chip: (text: String, tone: ChipTone)? {
        switch tone {
        case .critical: return (Copy.text(.checkChipCritical), .red)
        case .warning: return (Copy.text(.checkChipWarning), .orange)
        case .neutral, .muted: return nil
        }
    }
}
