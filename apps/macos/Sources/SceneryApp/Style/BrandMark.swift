import SceneryKit
import SwiftUI

/// The accent square with a white "S".
struct BrandMark: View {
    var body: some View {
        Text(String(Copy.text(.brandName).prefix(1)))
            .font(.system(size: 14, weight: .bold))
            .foregroundColor(Theme.textOnAccent)
            .frame(width: 22, height: 22)
            .background(RoundedRectangle(cornerRadius: Theme.Metric.chip).fill(Theme.accent))
    }
}

/// Brand mark and the uppercase wordmark, the toolbar's leading item. It is
/// the window's title, so it reads as one label to VoiceOver.
struct BrandView: View {
    var body: some View {
        HStack(spacing: 8) {
            BrandMark()
            Text(Copy.text(.brandName).uppercased())
                .font(.system(size: 16, weight: .heavy))
                .kerning(Theme.Metric.wordmarkTracking)
                .foregroundColor(Theme.text)
        }
        .padding(.horizontal, 4)
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Copy.text(.brandName))
    }
}
