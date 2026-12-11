import SceneryKit
import SwiftUI

/// The Scenery mark (the app icon's tile) at toolbar size.
struct BrandMark: View {
    private static let image = NSImage(data: BrandMarkData.png) ?? NSImage()

    var body: some View {
        Image(nsImage: Self.image)
            .resizable()
            .interpolation(.high)
            .frame(width: 24, height: 24)
            .clipShape(RoundedRectangle(cornerRadius: 5.5, style: .continuous))
            .accessibilityHidden(true)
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
