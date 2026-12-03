import SceneryKit
import SwiftUI

/// Picks the screen. Only Welcome exists so far.
struct RootView: View {
    var body: some View {
        WelcomeView(onScan: {})
            .frame(minWidth: 720, minHeight: 480)
            .background(Theme.background)
    }
}
