import AppKit
import SceneryKit

/// The only places the app asks macOS to open something: the report file,
/// a Finder window, a linked repository on GitHub, the Scenery site link and a portal page.
enum ExternalLinks {
    static func openReport(_ file: URL) {
        NSWorkspace.shared.open(file)
    }

    static func revealInFinder(_ url: URL) {
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }

    /// A linked repository's page on GitHub (`MarketSource.webURL` has already checked the address).
    static func openRepository(_ source: MarketSource) {
        if let url = source.webURL { NSWorkspace.shared.open(url) }
    }

    /// A portal page. `PortalLinks` built the address from the runner's validated registry.
    static func openURL(_ url: URL) {
        NSWorkspace.shared.open(url)
    }

    static func openScenerySite() {
        NSWorkspace.shared.open(AppConfig.siteURL)
    }
}
