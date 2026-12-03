import AppKit
import SceneryKit

/// The Save panel, starting in Downloads. The file is written by the model.
///
/// After a save AppKit may record the panel's last folder and size in
/// `~/Library/Preferences/dev.scenery.mac.plist`. There is no public switch
/// for that, and removing the keys (or the whole domain) afterwards still
/// leaves the plist file behind (checked 2026-12-02), so it is left as is.
@MainActor
final class SavePanel: ReportDestination {
    func chooseURL(defaultName: String) async -> URL? {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = defaultName
        panel.allowedFileTypes = ["html"]
        panel.canCreateDirectories = true
        panel.directoryURL = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
        return panel.runModal() == .OK ? panel.url : nil
    }
}
