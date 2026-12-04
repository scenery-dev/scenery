import SceneryKit
import SwiftUI

/// A small uppercase status label with a tone-coloured border and fill.
struct ChipView: View {
    let text: String
    let tone: ChipTone

    init(text: String, tone: ChipTone) {
        self.text = text
        self.tone = tone
    }

    var body: some View {
        Text(text.uppercased())
            .font(Theme.Font.micro)
            .kerning(Theme.Metric.microTracking)
            .foregroundColor(tone.foreground)
            .lineLimit(1)
            .padding(.vertical, 1)
            .padding(.horizontal, 7)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.chip).fill(tone.fill))
            .overlay(RoundedRectangle(cornerRadius: Theme.Metric.chip)
                .stroke(tone == .gray ? Theme.border : tone.foreground, lineWidth: Theme.Metric.hairline))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(text)
    }
}
