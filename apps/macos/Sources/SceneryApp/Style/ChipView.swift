import SceneryKit
import SwiftUI

/// A small uppercase status label with a tone-coloured border and fill.
struct ChipView: View {
    let text: String
    let tone: ChipTone
    let lines: Int

    init(text: String, tone: ChipTone, lines: Int = 1) {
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
                .stroke(tone == .gray ? Theme.border : tone.foreground, lineWidth: Theme.Metric.hairline))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(text)
    }
}
