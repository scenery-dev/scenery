import SceneryKit
import SwiftUI

/// Grouped rows on the surface colour, radius 12, with a hairline between rows.
struct FormGroup<Content: View>: View {
    let content: Content
    init(@ViewBuilder content: () -> Content) { self.content = content() }

    var body: some View {
        VStack(spacing: 0) { content }
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.surface))
    }
}

/// One row of a `FormGroup`. Draws a hairline above itself unless it is first.
struct FormRow<Trailing: View>: View {
    let label: String
    var sub: String?
    var isFirst = false
    let trailing: Trailing

    init(label: String, sub: String? = nil, isFirst: Bool = false, @ViewBuilder trailing: () -> Trailing) {
        self.label = label
        self.sub = sub
        self.isFirst = isFirst
        self.trailing = trailing()
    }

    var body: some View {
        VStack(spacing: 0) {
            if !isFirst { Theme.hairline.frame(height: 1) }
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
}
