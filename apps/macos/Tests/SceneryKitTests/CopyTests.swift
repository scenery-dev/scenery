import Foundation
import Testing
@testable import SceneryKit

struct CopyTests {
    @Test func every_key_has_text() {
        for key in CopyKey.allCases {
            let text = Copy.text(key)
            #expect(!text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, "\(key)")
        }
    }

    @Test func welcome_strings() {
        #expect(Copy.text(.welcomeTitle) == "See the AI tools on this Mac.")
        #expect(Copy.text(.welcomeBody)
            == "Scenery lists your skills, plugins and MCP servers. The scan runs on this Mac and nothing is sent.")
        #expect(Copy.text(.scanButton) == "Scan this Mac")
    }

    @Test func no_overclaiming_words() throws {
        let banned = try NSRegularExpression(
            pattern: #"(?i)\b(safe|safely|safety|clean|secure|secured|secures|guarantee[sd]?)\b"#)
        for key in CopyKey.allCases {
            let text = Copy.text(key)
            let range = NSRange(text.startIndex..., in: text)
            #expect(banned.firstMatch(in: text, range: range) == nil, "\(key): \(text)")
            #expect(!text.lowercased().contains("nothing will change"), "\(key): \(text)")
        }
    }

    @Test func views_use_the_copy_table() throws {
        let sources = Fixtures.packageRoot.appendingPathComponent("Sources/SceneryApp")
        let literal = try NSRegularExpression(pattern: #"(Text|Button|Label|Toggle|\.alert|\.help)\("[A-Za-z]"#)
        let files = FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)?
            .compactMap { $0 as? URL }
            .filter { $0.pathExtension == "swift" } ?? []
        #expect(!files.isEmpty)
        for file in files {
            let text = try String(contentsOf: file, encoding: .utf8)
            let range = NSRange(text.startIndex..., in: text)
            #expect(literal.firstMatch(in: text, range: range) == nil, "\(file.lastPathComponent) has a string literal")
        }
    }
}
