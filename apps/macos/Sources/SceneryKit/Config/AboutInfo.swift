import Foundation

/// What the Settings About section shows, as pure functions.
public enum AboutInfo {
    /// The bundle key the build script stamps with the short git commit the app was built from.
    public static let commitKey = "SceneryBuildCommit"

    /// "2.8.3 (ed8f083)"; the version alone when no commit is stamped; "dev" with no version.
    public static func appVersion(info: [String: Any]?) -> String {
        let version = (info?["CFBundleShortVersionString"] as? String)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
        guard let version, !version.isEmpty else { return "dev" }
        let commit = (info?[commitKey] as? String).map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
        guard let commit, !commit.isEmpty else { return version }
        return "\(version) (\(commit))"
    }

    /// The app's own version line, from the main bundle.
    public static var appVersion: String { appVersion(info: Bundle.main.infoDictionary) }

    /// "2.8.3" from `scenery --version` output ("scenery 2.8.3"); nil for anything else.
    public static func runnerVersion(fromOutput output: String) -> String? {
        let lines = output.split(whereSeparator: \.isNewline)
        guard lines.count == 1 else { return nil }
        let words = lines[0].split(separator: " ", omittingEmptySubsequences: true)
        guard words.count == 2, words[0] == "scenery" else { return nil }
        return String(words[1])
    }
}
