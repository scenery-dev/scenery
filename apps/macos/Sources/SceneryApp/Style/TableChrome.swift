import SceneryKit
import SwiftUI

/// The 1pt line between rows.
struct ScnRowDivider: View {
    @Environment(\.colorSchemeContrast) private var contrast
    var body: some View {
        Rectangle().fill(contrast.scnBorder).frame(height: Theme.Metric.hairline)
            .accessibilityHidden(true)
    }
}
