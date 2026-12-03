import AppKit
import SceneryKit

/// The only places the app asks macOS to open something: the report file,
/// a Finder window, and the Scenery site link.
enum ExternalLinks {
    static func openReport(_ file: URL) {
        NSWorkspace.shared.open(file)
    }

    static func revealInFinder(_ url: URL) {
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }

    static func openScenerySite() {
        NSWorkspace.shared.open(AppConfig.siteURL)
    }
}
