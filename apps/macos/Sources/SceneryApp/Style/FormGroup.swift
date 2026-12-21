import SceneryKit
import SwiftUI

/// Collects a `FormGroup`'s rows as an array, so the group can draw a hairline between them.
@resultBuilder
enum FormRowBuilder {
    static func buildExpression<V: View>(_ row: V) -> [AnyView] { [AnyView(row)] }
    static func buildBlock(_ parts: [AnyView]...) -> [AnyView] { parts.flatMap { $0 } }
    static func buildOptional(_ part: [AnyView]?) -> [AnyView] { part ?? [] }
    static func buildEither(first part: [AnyView]) -> [AnyView] { part }
    static func buildEither(second part: [AnyView]) -> [AnyView] { part }
    static func buildArray(_ parts: [[AnyView]]) -> [AnyView] { parts.flatMap { $0 } }
}

/// Grouped rows on the surface colour, radius 12, with a hairline between rows (drawn here, so a caller
/// cannot get a stray line). Children are `FormRow`s.
struct FormGroup: View {
    let rows: [AnyView]
    init(@FormRowBuilder content: () -> [AnyView]) { rows = content() }

    var body: some View {
        VStack(spacing: 0) {
            ForEach(rows.indices, id: \.self) { index in
                if index > 0 { Theme.hairline.frame(height: 1) }
                rows[index]
            }
        }
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.surface))
    }
}

/// One row of a `FormGroup`.
struct FormRow<Trailing: View>: View {
    let label: String
    var sub: String?
    /// The sub line is a path: mono, one line, cut in the middle, whole on hover.
    var subIsPath: Bool
    let trailing: Trailing

    init(label: String, sub: String? = nil, subIsPath: Bool = false, @ViewBuilder trailing: () -> Trailing) {
        self.label = label
        self.sub = sub
        self.subIsPath = subIsPath
        self.trailing = trailing()
    }

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(shown: label).font(Theme.Font.body).foregroundColor(Theme.text)
                if let sub {
                    if subIsPath {
                        Text(shown: sub).font(Theme.Font.mono).foregroundColor(Theme.textSecondary)
                            .lineLimit(1).truncationMode(.middle).shownHelp(sub).textSelection(.enabled)
                    } else {
                        Text(shown: sub).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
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
