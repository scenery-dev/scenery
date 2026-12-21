import SceneryKit
import SwiftUI

/// What one compared file shows: its line diff, or one plain sentence (not text, a secret-named file, a link, an
/// empty folder, a permission-only change, too large). Shared by the Compare sheet and the choose-a-copy sheets.
struct FileContentView: View {
    let content: ComparePresentation.Content
    /// Names the first copy's size line ("Claude Code: 2 KB"); nil keeps "This copy: 2 KB".
    let hereLabel: String?
    let otherLabel: String

    var body: some View {
        switch content {
        case .diff(let hunks): DiffView(hunks: hunks)
        case .notText(let here, let other): Self.message(Copy.text(.compareNotText), sides(here, other))
        case .withheld(let here, let other): Self.message(Copy.text(.compareWithheld), sides(here, other))
        case .link(let here, let other):
            Self.message(nil, sides(here.isEmpty ? Copy.text(.compareNoLink) : Copy.format(.compareLinkTo, here),
                                    other.isEmpty ? Copy.text(.compareNoLink) : Copy.format(.compareLinkTo, other),
                                    keepEmpty: true))
        case .folder: Self.message(Copy.text(.compareFolder), [])
        case .execOnly: Self.message(Copy.text(.compareExecOnly), [])
        case .truncated: Self.message(Copy.text(.compareTruncated), [])
        case .tooLarge: Self.message(Copy.text(.compareTooLarge), [])
        }
    }

    private func sides(_ here: String, _ other: String, keepEmpty: Bool = false) -> [String] {
        let hereLine = hereLabel.map { Copy.format(.compareSizeOther, $0, here) } ?? Copy.format(.compareSizeHere, here)
        return [here.isEmpty && !keepEmpty ? nil : hereLine,
                other.isEmpty && !keepEmpty ? nil : Copy.format(.compareSizeOther, otherLabel, other)].compactMap { $0 }
    }

    static func message(_ text: String?, _ details: [String]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            if let text {
                Text(shown: text).font(Theme.Font.body).foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(details, id: \.self) { line in
                Text(shown: line).font(Theme.Font.mono).foregroundColor(Theme.textSecondary).textSelection(.enabled)
            }
        }
        .padding(16)
    }
}
