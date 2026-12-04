import SceneryKit
import SwiftUI

extension ColorSchemeContrast {
    /// Increase Contrast: borders use the muted text colour.
    var scnBorder: Color { self == .increased ? Theme.textMuted : Theme.border }
}

private struct ScnCard: ViewModifier {
    let padding: EdgeInsets
    @Environment(\.colorSchemeContrast) private var contrast

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        content
            .padding(padding)
            .background(shape.fill(Theme.card))
            .overlay(shape.stroke(contrast == .increased ? Theme.textMuted : Theme.border,
                                  lineWidth: Theme.Metric.borderWidth))
    }
}

private struct ScnNotice: ViewModifier {
    let tone: ChipTone
    @Environment(\.colorSchemeContrast) private var contrast

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: Theme.Metric.card)
        content
            .padding(.vertical, Theme.Metric.gapMedium)
            .padding(.horizontal, Theme.Metric.gapLarge)
            .background(shape.fill(tone.fill))
            .overlay(shape.stroke(tone == .gray ? (contrast == .increased ? Theme.textMuted : Theme.border) : tone.foreground, lineWidth: Theme.Metric.borderWidth))
    }
}

extension View {
    /// A card: card surface, 2pt border, radius 8, padding 16 / 18 unless given.
    func scnCard(padding: EdgeInsets = EdgeInsets(
        top: Theme.Metric.cardVertical, leading: Theme.Metric.cardHorizontal,
        bottom: Theme.Metric.cardVertical, trailing: Theme.Metric.cardHorizontal)) -> some View {
        modifier(ScnCard(padding: padding))
    }

    /// A tinted notice: tone-dim fill with a tone-coloured border.
    func scnNotice(tone: ChipTone) -> some View {
        modifier(ScnNotice(tone: tone))
    }
}
