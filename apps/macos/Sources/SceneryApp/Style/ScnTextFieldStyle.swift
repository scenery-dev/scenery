import SceneryKit
import SwiftUI

/// A portal input: background surface, 2pt border, radius 6.
struct ScnTextFieldStyle: TextFieldStyle {
    func _body(configuration: TextField<Self._Label>) -> some View {
        Field(content: configuration)
    }

    private struct Field<Content: View>: View {
        let content: Content
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.colorSchemeContrast) private var contrast
        @FocusState private var focused: Bool

        var body: some View {
            let shape = RoundedRectangle(cornerRadius: Theme.Metric.input)
            content
                .textFieldStyle(.plain)
                .focused($focused)
                .font(Theme.Font.small)
                .foregroundColor(Theme.text)
                .padding(.vertical, 6)
                .padding(.horizontal, 10)
                .frame(minHeight: 28)
                .background(shape.fill(Theme.background))
                .overlay(shape.stroke(focused ? Theme.accent : (contrast == .increased ? Theme.textMuted : Theme.border),
                                      lineWidth: Theme.Metric.borderWidth))
                .opacity(isEnabled ? 1 : Theme.Metric.disabledOpacity)
        }
    }
}
