import SceneryKit
import SwiftUI

/// The portal's buttons. Keeps the system's keyboard behaviour (the style
/// only draws): key equivalents are set on the Button, the focus ring is
/// drawn here when the button has keyboard focus.
struct ScnButtonStyle: ButtonStyle {
    enum Variant: Equatable {
        case primary, secondary, danger, ghost
        /// Row action: 2pt border and text in the given colour.
        case outline(Color)
    }

    enum Size { case md, sm }

    let variant: Variant
    let size: Size

    init(_ variant: Variant, size: Size = .md) {
        self.variant = variant
        self.size = size
    }

    func makeBody(configuration: Configuration) -> some View {
        StyledLabel(configuration: configuration, variant: variant, size: size)
    }

    struct StyledLabel: View {
        let configuration: ButtonStyleConfiguration
        let variant: Variant
        let size: Size
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.isFocused) private var isFocused
        @Environment(\.colorSchemeContrast) private var contrast
        @State private var hovering = false

        var body: some View {
            let hover = hovering && isEnabled
            let shape = RoundedRectangle(cornerRadius: Theme.Metric.control)
            configuration.label
                .font(isOutline ? Theme.Font.buttonSm : (size == .md ? Theme.Font.buttonMd : Theme.Font.buttonSm))
                .foregroundColor(foreground(hover: hover))
                .padding(.vertical, vertical)
                .padding(.horizontal, horizontal)
                .frame(minHeight: minHeight)
                .background(shape.fill(fill(hover: hover)))
                .overlay(shape.stroke(stroke(hover: hover), lineWidth: borderWidth))
                .overlay(shape.inset(by: -3).stroke(Theme.accent, lineWidth: 2).opacity(isFocused ? 1 : 0))
                .contentShape(shape)
                .opacity(isEnabled ? (configuration.isPressed ? 0.8 : 1) : Theme.Metric.disabledOpacity)
                .onHover { hovering = $0 }
        }

        private var isOutline: Bool { if case .outline = variant { return true } else { return false } }
        private var borderWidth: CGFloat { isOutline ? Theme.Metric.borderWidth : Theme.Metric.hairline }
        private var vertical: CGFloat { isOutline ? 5 : (size == .md ? 7 : 4) }
        private var horizontal: CGFloat { isOutline ? 12 : (size == .md ? 16 : 12) }
        private var minHeight: CGFloat {
            // 28pt is the floor for any control; the portal's sizes sit above it.
            isOutline ? 28 : (size == .md ? Theme.Metric.buttonHeightMd : Theme.Metric.buttonHeightSm)
        }

        private func foreground(hover: Bool) -> Color {
            switch variant {
            case .primary: return Theme.textOnAccent
            case .secondary: return hover ? Theme.accent : Theme.text
            case .danger: return Theme.red
            case .ghost: return hover ? Theme.text : Theme.textMuted
            case .outline(let color): return color
            }
        }

        private func fill(hover: Bool) -> Color {
            switch variant {
            case .primary: return Theme.accent
            case .danger: return hover ? Theme.redDim : .clear
            case .ghost: return hover ? Theme.accentWash : .clear
            case .secondary, .outline: return .clear
            }
        }

        private func stroke(hover: Bool) -> Color {
            switch variant {
            case .primary: return Theme.accent
            case .secondary: return hover ? Theme.accent : border
            case .danger: return Theme.red
            case .ghost: return .clear
            case .outline(let color): return color
            }
        }

        /// Increase Contrast: borders use the muted text colour.
        private var border: Color { contrast == .increased ? Theme.textMuted : Theme.border }
    }
}
