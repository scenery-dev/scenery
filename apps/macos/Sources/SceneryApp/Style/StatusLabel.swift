import SceneryKit
import SwiftUI

/// A 6 pt dot and a word, the dot on the text baseline. The word alone is the accessibility label.
struct StatusLabel: View {
    let status: StatusWord

    init(_ status: StatusWord) { self.status = status }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            if status.tone != .none {
                dot
                    .alignmentGuide(.firstTextBaseline) { d in d[VerticalAlignment.center] + 3.5 }
                    .accessibilityHidden(true)
            }
            Text(shown: status.word)
                .font(Theme.Font.body)
                .foregroundColor(status.tone == .none ? Theme.textSecondary : Theme.text)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(status.word)
    }

    private var dot: some View { StatusDot(tone: status.tone) }
}

/// The 6 pt status dot for a tone (nothing for `.none`).
struct StatusDot: View {
    let tone: StatusTone

    var body: some View {
        switch tone {
        case .ok: Circle().fill(Theme.positive).frame(width: 6, height: 6)
        case .cue:
            Circle().fill(Theme.cue).frame(width: 6, height: 6)
                .overlay(Circle().strokeBorder(Theme.cueRing, lineWidth: 0.5))
        case .bad: Circle().fill(Theme.danger).frame(width: 6, height: 6)
        case .idle: Circle().fill(Theme.idle).frame(width: 6, height: 6)
        case .busy: Circle().strokeBorder(Theme.idle, lineWidth: 1.5).frame(width: 7, height: 7)
        case .none: EmptyView()
        }
    }
}
