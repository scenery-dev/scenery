import Foundation

/// Runner words shown to the user: one short plain line. Escape sequences and control characters are gone, the
/// home folder is "~", another user's folder is "/Users/…", and it is cut at 120 characters.
public enum RunnerText {
    /// nil when nothing useful is left.
    public static func detail(_ raw: String, home: URL, limit: Int = 120) -> String? {
        let plain = stripEscapes(raw)
        let lines = plain.split(whereSeparator: { $0.isNewline || $0 == "\r" })
        for candidate in lines {
            let line = mask(clean(String(candidate)), home: home)
            if line.isEmpty { continue }
            return line.count > limit ? String(line.prefix(limit - 1)) + "\u{2026}" : line
        }
        return nil
    }

    /// CSI (`ESC [ … final`), OSC (`ESC ] … BEL` or `ESC \`) and other two-character escapes.
    private static func stripEscapes(_ text: String) -> String {
        var out = text
        for pattern in ["\u{1B}\\][^\u{07}\u{1B}]*(?:\u{07}|\u{1B}\\\\)?", "\u{1B}\\[[0-?]*[ -/]*[@-~]", "\u{1B}[@-Z\\\\-_]"] {
            out = out.replacingOccurrences(of: pattern, with: "", options: .regularExpression)
        }
        return out
    }

    /// Tabs become a space, every other control character goes, runs of spaces collapse.
    private static func clean(_ line: String) -> String {
        var out = ""
        for scalar in line.unicodeScalars {
            if scalar == "\t" { out.unicodeScalars.append(" ") }
            else if scalar.properties.generalCategory == .control { continue }
            else { out.unicodeScalars.append(scalar) }
        }
        return out.replacingOccurrences(of: " {2,}", with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespaces)
    }

    /// The home folder (as given, resolved, and with `/private` added or dropped) becomes "~" only where it ends at
    /// a path boundary; any other `/Users/<name>` folder becomes `/Users/…`.
    private static func mask(_ line: String, home: URL) -> String {
        var forms: [String] = []
        for path in [home.standardizedFileURL.path, home.resolvingSymlinksInPath().path] where path.count > 1 {
            forms.append(path)
            if path.hasPrefix("/private/") { forms.append(String(path.dropFirst("/private".count))) }
            else { forms.append("/private" + path) }
        }
        var out = line
        for path in Set(forms).sorted(by: { $0.count > $1.count }) {
            let pattern = "(?<![A-Za-z0-9._-])" + NSRegularExpression.escapedPattern(for: path) + "(?![A-Za-z0-9._~+@-])"
            out = out.replacingOccurrences(of: pattern, with: "~", options: .regularExpression)
        }
        return out.replacingOccurrences(of: "/Users/[^/\\s]+(?=/)", with: "/Users/\u{2026}", options: .regularExpression)
    }
}
