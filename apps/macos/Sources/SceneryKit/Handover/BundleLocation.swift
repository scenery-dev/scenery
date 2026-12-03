import Foundation

/// Where the app runs from. `scenery daemon install` writes the helper's
/// path into the agent plist, so the app must be somewhere that lasts: a
/// translocated or Downloads copy would leave the agent pointing at a path
/// that goes away.
public enum BundleLocation {
    public static func canEnable(bundleURL: URL, home: URL) -> Bool {
        let path = bundleURL.standardizedFileURL.path
        if path.contains("/AppTranslocation/") { return false }
        let parts = URL(fileURLWithPath: path).pathComponents
        let roots = [URL(fileURLWithPath: "/Applications"),
                     home.standardizedFileURL.appendingPathComponent("Applications")]
        return roots.contains { root in
            let r = root.pathComponents
            // Inside the folder, not the folder itself.
            return parts.count > r.count && Array(parts.prefix(r.count)) == r
        }
    }
}
