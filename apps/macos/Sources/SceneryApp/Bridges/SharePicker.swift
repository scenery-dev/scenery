import AppKit
import SceneryKit
import SwiftUI

/// A "Share" button that opens the system share sheet for one file.
struct SharePicker: NSViewRepresentable {
    let file: URL

    func makeNSView(context: Context) -> NSButton {
        let button = NSButton(title: Copy.text(.reportShare), target: context.coordinator,
                              action: #selector(Coordinator.share(_:)))
        button.bezelStyle = .rounded
        return button
    }

    func updateNSView(_ button: NSButton, context: Context) {
        context.coordinator.file = file
    }

    func makeCoordinator() -> Coordinator { Coordinator(file: file) }

    final class Coordinator: NSObject {
        var file: URL
        init(file: URL) { self.file = file }

        @objc func share(_ sender: NSButton) {
            NSSharingServicePicker(items: [file]).show(relativeTo: sender.bounds, of: sender, preferredEdge: .minY)
        }
    }
}
