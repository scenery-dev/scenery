import SceneryKit
import SwiftUI

/// The portal's buttons. Keeps the system's keyboard behaviour (the style
/// only draws): key equivalents are set on the Button, the focus ring is
/// drawn here when the button has keyboard focus.
struct ScnButtonStyle: ButtonStyle {
    enum Variant: Equatable {
        case primary, secondary, danger, ghost
        /// Row action: a pill's shape (height 24, capsule), text in the given colour on a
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
                .font(isPill ? Theme.Font.body.weight(.semibold) : (size == .md ? Theme.Font.body : Theme.Font.body))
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
            case .primary: return Theme.onAccent
            case .secondary: return hover ? Theme.accent : Theme.text
            case .danger: return Theme.danger
            case .ghost: return hover ? Theme.text : Theme.textSecondary
            case .pill(let color): return color
            }
        }

        private func fill(hover: Bool, pressed: Bool) -> Color {
            switch variant {
            case .primary: return Theme.accent
            case .danger: return hover ? Theme.removeBackground : .clear
            case .ghost: return hover ? Theme.accentTint : .clear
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
            case .danger: return Theme.danger
            case .ghost: return .clear
            case .pill(let color): return contrast == .increased ? color : .clear
            }
        }

        /// Increase Contrast: borders use the muted text colour.
        private var border: Color { contrast == .increased ? Theme.textSecondary : Theme.hairline }
    }
}

// MARK: - Portal buttons

/// The portal's four button kinds.
enum ScnButtonKind: Equatable { case primary, secondary, destructive, link }

/// Draws primary, secondary, destructive and link buttons itself, so they look the same on macOS 12-26 and in
/// off-screen renders. Native metrics: 28 pt regular, 22 pt small, 12 / 8 pt padding, 13 / 11 pt text,
/// a capsule on macOS 26 and later and a 6 pt rounded rectangle before. Focus: the system draws its own ring on the
/// focusable button (no hand-drawn ring, which `\.isFocused` never drives in a button style).
struct ScnNativeButtonStyle: ButtonStyle {
    let kind: ScnButtonKind
    let size: ControlSize
    let leavesApp: Bool

    func makeBody(configuration: Configuration) -> some View {
        Content(configuration: configuration, kind: kind, size: size, leavesApp: leavesApp)
    }

    struct Content: View {
        let configuration: ButtonStyleConfiguration
        let kind: ScnButtonKind
        let size: ControlSize
        let leavesApp: Bool
        @Environment(\.isEnabled) private var isEnabled

        private var small: Bool { size == .small }
        private var fontSize: CGFloat { small ? Theme.Font.Size.caption : Theme.Font.Size.body }

        var body: some View {
            if kind == .link { link } else if #available(macOS 26, *) { boxed(Capsule()) } else { boxed(RoundedRectangle(cornerRadius: 6, style: .continuous)) }
        }

        private var link: some View {
            HStack(spacing: 4) {
                configuration.label
                if leavesApp {
                    Image(systemName: "arrow.up.right").font(.system(size: fontSize)).accessibilityHidden(true)
                }
            }
            .font(.system(size: fontSize))
            .foregroundColor(Theme.accentText)
            .opacity(isEnabled ? (configuration.isPressed ? 0.7 : 1) : 0.5)
            .contentShape(Rectangle())
        }

        private func boxed<S: InsettableShape>(_ shape: S) -> some View {
            HStack(spacing: 4) {
                configuration.label
                if leavesApp {
                    Image(systemName: "arrow.up.right").font(.system(size: fontSize)).accessibilityHidden(true)
                }
            }
                .font(.system(size: fontSize, weight: kind == .primary ? .medium : .regular))
                .foregroundColor(foreground)
                .padding(.horizontal, small ? 8 : 12)
                .frame(minHeight: small ? 22 : 28)
                .background(shape.fill(fill))
                .overlay(shape.fill(Color.black.opacity(configuration.isPressed ? 0.08 : 0)))
                .contentShape(shape)
                .opacity(isEnabled ? 1 : 0.5)
        }

        private var foreground: Color {
            switch kind {
            case .primary: return Theme.onAccent
            case .destructive: return Theme.danger
            default: return Theme.text
            }
        }

        private var fill: Color { kind == .primary ? Theme.accent : Theme.raised }
    }
}

extension View {
    /// Row buttons use `.small`; header and sheet buttons `.regular`. `isDefault` (primary only) makes Return press it.
    /// `leavesApp` adds the trailing arrow to a link.
    @ViewBuilder func scnButton(_ kind: ScnButtonKind, size: ControlSize = .regular, isDefault: Bool = false,
                                leavesApp: Bool = false) -> some View {
        let style = ScnNativeButtonStyle(kind: kind, size: size, leavesApp: leavesApp)
        if isDefault && kind == .primary {
            buttonStyle(style).keyboardShortcut(.defaultAction)
        } else {
            buttonStyle(style)
        }
    }
}
