import AppKit
import SceneryKit

/// The Save panel, starting in Downloads. The file is written by the model.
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
