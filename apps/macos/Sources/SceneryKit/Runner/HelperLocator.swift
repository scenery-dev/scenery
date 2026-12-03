import Foundation

/// Finds the `scenery` helper the app runs.
public enum HelperLocator {
    /// `<bundle>/Contents/MacOS/scenery` when it exists and is executable.
    /// Otherwise, and only for a build that is not a `.app` (e.g. `swift run`),
    /// `SCENERY_APP_HELPER`. Otherwise nil.
    public static func resolve(bundleURL: URL, environment: [String: String]) -> URL? {
        let bundled = bundleURL.appendingPathComponent("Contents/MacOS/scenery")
        if FileManager.default.isExecutableFile(atPath: bundled.path) {
            return bundled
        }
        guard bundleURL.pathExtension != "app",
              let override = environment["SCENERY_APP_HELPER"], !override.isEmpty
        else { return nil }
        return URL(fileURLWithPath: override)
    }
}
