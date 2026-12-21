import SceneryKit
import SwiftUI

/// Sheet surface: surface background, 20pt padding. Sheets draw their own
/// buttons; the keyboard shortcuts stay on the buttons themselves.
private struct ScnSheet: ViewModifier {
    func body(content: Content) -> some View {
        content
            .padding(20)
            .background(Theme.surface)
    }
}

extension View {
    func scnSheet() -> some View { modifier(ScnSheet()) }
}

/// A sheet's or card's dialog title (15 medium, sentence case, no period).
struct ScnDialogTitle: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View {
        Text(shown: text)
            .font(Theme.Font.heading)
            .foregroundColor(Theme.text)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A sentence-case label above a form field or a group in a sheet, in the detail page's section style.
struct ScnFieldLabel: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View {
        Text(shown: text)
            .font(Theme.Font.bodyMedium)
            .foregroundColor(Theme.text)
            .accessibilityHidden(true)
    }
}

/// A full-window screen: one centred card on the page background.
struct ScnCardScreen<Content: View>: View {
    let maxWidth: CGFloat
    let content: Content

    init(maxWidth: CGFloat = 560, @ViewBuilder content: () -> Content) {
        self.maxWidth = maxWidth
        self.content = content()
    }

    var body: some View {
        GeometryReader { geo in
            ScrollView {
                VStack(spacing: 0) {
                    Spacer(minLength: 0)
                    content
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(EdgeInsets(top: 24, leading: 24, bottom: 24, trailing: 24))
                        .frame(maxWidth: maxWidth)
                    Spacer(minLength: 0)
                }
                .padding(Theme.Metric.pagePadding)
                .frame(width: geo.size.width, alignment: .center)
                .frame(minHeight: geo.size.height)
            }
        }
        .background(Theme.surface)
    }
}
