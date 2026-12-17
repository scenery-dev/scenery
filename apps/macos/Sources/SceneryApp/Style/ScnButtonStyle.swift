import SceneryKit
import SwiftUI

/// The portal's buttons. Keeps the system's keyboard behaviour (the style
/// only draws): key equivalents are set on the Button, the focus ring is
/// drawn here when the button has keyboard focus.
struct ScnButtonStyle: ButtonStyle {
    enum Variant: Equatable {
        case primary, secondary, danger, ghost
        /// Row action: the status pill's shape and size (`ChipView`), text in the given colour on a
        /// tint of it that deepens on hover and press; a hairline border only under Increase Contrast.
        case pill(Color)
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
            let shape = RoundedRectangle(cornerRadius: isPill ? Theme.Metric.pillRadius : Theme.Metric.control,
                                         style: isPill ? .continuous : .circular)
            configuration.label
                .font(isPill ? Theme.Font.pill.weight(.semibold) : (size == .md ? Theme.Font.buttonMd : Theme.Font.buttonSm))
                .foregroundColor(foreground(hover: hover))
                .padding(.vertical, vertical)
                .padding(.horizontal, horizontal)
                .frame(minHeight: minHeight)
                .background(shape.fill(fill(hover: hover, pressed: configuration.isPressed)))
                .overlay(shape.stroke(stroke(hover: hover), lineWidth: Theme.Metric.hairline))
                .overlay(shape.inset(by: -3).stroke(Theme.accent, lineWidth: 2).opacity(isFocused ? 1 : 0))
                .contentShape(shape)
                .opacity(isEnabled ? (configuration.isPressed && !isPill ? 0.8 : 1) : Theme.Metric.disabledOpacity)
                .onHover { hovering = $0 }
        }

        private var isPill: Bool { if case .pill = variant { return true } else { return false } }
        private var vertical: CGFloat { isPill ? 4 : (size == .md ? 7 : 4) }
        private var horizontal: CGFloat { isPill ? Theme.Metric.pillHorizontal : (size == .md ? 16 : 12) }
        private var minHeight: CGFloat {
            // A row action matches the status pill (24pt, also its hit area); the portal's sizes sit above it.
            isPill ? Theme.Metric.pillHeight : (size == .md ? Theme.Metric.buttonHeightMd : Theme.Metric.buttonHeightSm)
        }

        private func foreground(hover: Bool) -> Color {
            switch variant {
            case .primary: return Theme.textOnAccent
            case .secondary: return hover ? Theme.accent : Theme.text
            case .danger: return Theme.red
            case .ghost: return hover ? Theme.text : Theme.textMuted
            case .pill(let color): return color
            }
        }

        private func fill(hover: Bool, pressed: Bool) -> Color {
            switch variant {
            case .primary: return Theme.accent
            case .danger: return hover ? Theme.redDim : .clear
            case .ghost: return hover ? Theme.accentWash : .clear
            case .secondary: return .clear
            case .pill(let color):
                guard isEnabled else { return color.opacity(0.12) }
                return color.opacity(pressed ? 0.30 : (hover ? 0.20 : 0.12))
            }
        }

        private func stroke(hover: Bool) -> Color {
            switch variant {
            case .primary: return Theme.accent
            case .secondary: return hover ? Theme.accent : border
            case .danger: return Theme.red
            case .ghost: return .clear
            case .pill(let color): return contrast == .increased ? color : .clear
            }
        }

        /// Increase Contrast: borders use the muted text colour.
        private var border: Color { contrast == .increased ? Theme.textMuted : Theme.border }
    }
}

// MARK: - Native buttons

/// The portal's four button kinds, drawn by the system's own controls.
enum ScnButtonKind: Equatable { case primary, secondary, destructive, link }

private struct ScnNativeButton: ViewModifier {
    let kind: ScnButtonKind
    let size: ControlSize
    let isDefault: Bool
    let leavesApp: Bool

    @ViewBuilder func body(content: Content) -> some View {
        switch kind {
        case .primary:
            if isDefault {
                content.buttonStyle(.borderedProminent).tint(Theme.accent).controlSize(size)
                    .keyboardShortcut(.defaultAction)
            } else {
                content.buttonStyle(.borderedProminent).tint(Theme.accent).controlSize(size)
            }
        case .secondary:
            content.buttonStyle(.bordered).controlSize(size)
        case .destructive:
            // Never prominent, never the default button.
            content.foregroundColor(Theme.danger).buttonStyle(.bordered).controlSize(size)
        case .link:
            HStack(spacing: 4) {
                content
                if leavesApp {
                    Image(systemName: "arrow.up.right").font(.system(size: 11)).accessibilityHidden(true)
                }
            }
            .buttonStyle(.plain).foregroundColor(Theme.accentText).controlSize(size)
        }
    }
}

extension View {
    /// Row buttons use `.small`; header and sheet buttons `.regular`. `isDefault` (primary only) makes Return press it.
    /// `leavesApp` adds the trailing arrow to a link.
    func scnButton(_ kind: ScnButtonKind, size: ControlSize = .regular, isDefault: Bool = false,
                   leavesApp: Bool = false) -> some View {
        modifier(ScnNativeButton(kind: kind, size: size, isDefault: isDefault && kind == .primary,
                                 leavesApp: leavesApp))
    }
}
