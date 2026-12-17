import SceneryKit
import SwiftUI

/// Grouped rows on the surface colour, radius 12, with a hairline between rows (drawn here, so a caller
/// cannot get a stray line). Children are `FormRow`s.
struct FormGroup<Content: View>: View {
    let content: Content
    init(@ViewBuilder content: () -> Content) { self.content = content() }

    var body: some View {
        _VariadicView.Tree(Rows()) { content }
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.surface))
    }

    private struct Rows: _VariadicView_UnaryViewRoot {
        func body(children: _VariadicView.Children) -> some View {
            VStack(spacing: 0) {
                ForEach(Array(children.enumerated()), id: \.offset) { index, child in
                    if index > 0 { Theme.hairline.frame(height: 1) }
                    child
                }
            }
        }
    }
}

/// One row of a `FormGroup`.
struct FormRow<Trailing: View>: View {
    let label: String
    var sub: String?
    let trailing: Trailing

    init(label: String, sub: String? = nil, @ViewBuilder trailing: () -> Trailing) {
        self.label = label
        self.sub = sub
        self.trailing = trailing()
    }

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(label).font(.system(size: 13)).foregroundColor(Theme.text)
                if let sub {
                    Text(sub).font(.system(size: 11)).foregroundColor(Theme.textSecondary)
                }
            }
            Spacer(minLength: 8)
            trailing
        }
        .padding(.vertical, 8)
        .padding(.horizontal, 10)
        .frame(minHeight: 40)
    }
}
