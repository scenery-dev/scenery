import Foundation
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// Hidden characters (bidi controls, zero-width, other control and format characters) are shown as codes, so the
/// text on screen is the text the agent reads.
struct VisibleTextTests {
    @Test func bidi_controls_are_escaped() {
        for v in Array(0x202A...0x202E) + Array(0x2066...0x2069) + [0x200E, 0x200F, 0x061C] {
            let c = String(Character(Unicode.Scalar(UInt32(v))!))
            let code = String(format: "⟨U+%04X⟩", v)
            #expect(VisibleText.escaped("a" + c + "b") == "a" + code + "b", "\(code)")
            #expect(VisibleText.escapedLine("a" + c + "b") == "a" + code + "b", "\(code)")
        }
        #expect(VisibleText.escaped("evil\u{202E}txt.exe") == "evil⟨U+202E⟩txt.exe")
    }

    @Test func zero_width_and_bom_are_escaped() {
        for v in [0x200B, 0x200C, 0x200D, 0x2060, 0xFEFF] {
            let c = String(Character(Unicode.Scalar(UInt32(v))!))
            let code = String(format: "⟨U+%04X⟩", v)
            #expect(VisibleText.escaped("x" + c + "y") == "x" + code + "y", "\(code)")
            #expect(VisibleText.escapedLine("x" + c + "y") == "x" + code + "y", "\(code)")
        }
    }

    @Test func other_control_and_format_characters_are_escaped_but_tab_and_newline_stay() {
        #expect(VisibleText.escaped("a\u{0}b\u{1B}c\u{7F}d\u{85}e") == "a⟨U+0000⟩b⟨U+001B⟩c⟨U+007F⟩d⟨U+0085⟩e")
        // Soft hyphen and a Unicode tag character are format characters too.
        #expect(VisibleText.escaped("a\u{AD}b\u{E0041}") == "a⟨U+00AD⟩b⟨U+E0041⟩")
        #expect(VisibleText.escaped("a\tb\nc") == "a\tb\nc")
        #expect(VisibleText.escapedLine("a\tb") == "a\tb")
        // Line and paragraph separators break a line where none shows.
        #expect(VisibleText.escapedLine("a\u{2028}b\u{2029}c") == "a⟨U+2028⟩b⟨U+2029⟩c")
        // A carriage return inside a line is a code; one ending the line (CRLF) keeps its ␍ mark.
        #expect(VisibleText.escapedLine("a\rb") == "a⟨U+000D⟩b")
        #expect(VisibleText.escapedLine("ab\r") == "ab\u{240D}")
        #expect(!VisibleText.hasHidden("ab\r"))
    }

    @Test func ordinary_text_is_unchanged() {
        let plain = ["notes", "Café résumé", "日本語のスキル", "مرحبا بالعالم", "שלום", "emoji 😀👍🏽 ❤️ 🇫🇷", "~/x/y z.md"]
        for s in plain {
            #expect(VisibleText.escaped(s) == s, "\(s)")
            #expect(VisibleText.escapedLine(s) == s, "\(s)")
            #expect(!VisibleText.hasHidden(s), "\(s)")
        }
    }

    /// The rule: a zero-width joiner inside an emoji sequence stays in names, paths and descriptions; anywhere else,
    /// and everywhere in a diff line, it is a code.
    @Test func zwj_rule() {
        let family = "👨\u{200D}👩\u{200D}👧"
        let rainbow = "🏳️\u{200D}🌈"
        #expect(VisibleText.escaped("team " + family) == "team " + family)
        #expect(VisibleText.escaped(rainbow) == rainbow)
        #expect(VisibleText.escaped("a\u{200D}b") == "a⟨U+200D⟩b")
        #expect(VisibleText.escaped("😀\u{200D}b") == "😀⟨U+200D⟩b")
        #expect(VisibleText.escaped("a\u{200D}😀") == "a⟨U+200D⟩😀")
        #expect(VisibleText.escapedLine(family) == "👨⟨U+200D⟩👩⟨U+200D⟩👧")
        #expect(VisibleText.hasHidden(family))
    }

    @Test func word_ranges_follow_the_escapes() {
        // "ab\u{202E}cd": the changed range covers "\u{202E}c" (UTF-16 2..<4).
        let (text, ranges) = VisibleText.escapedLine("ab\u{202E}cd", ranges: [2..<4, 4..<5, 0..<5])
        #expect(text == "ab⟨U+202E⟩cd")
        let ns = text as NSString
        #expect(ranges.map { ns.substring(with: NSRange(location: $0.lowerBound, length: $0.count)) }
                == ["⟨U+202E⟩c", "d", "ab⟨U+202E⟩cd"])
        // A surrogate pair is two UTF-16 units in and out.
        let (e, r) = VisibleText.escapedLine("😀\u{200B}x", ranges: [0..<2, 2..<4])
        #expect(e == "😀⟨U+200B⟩x")
        let ens = e as NSString
        #expect(r.map { ens.substring(with: NSRange(location: $0.lowerBound, length: $0.count)) } == ["😀", "⟨U+200B⟩x"])
        // A trailing CR: same length, same ranges.
        #expect(VisibleText.escapedLine("ab\r", ranges: [0..<3]).ranges == [0..<3])
    }

    @Test func diff_cells_show_escapes() {
        let attributed = DiffStyle.attributed("ab\u{202E}cd", kind: .added, ranges: [2..<4])
        #expect(String(attributed.characters) == "ab⟨U+202E⟩cd")
        #expect(DiffView.visible("x\u{2066}y\r") == "x⟨U+2066⟩y\u{240D}")
    }

    private func pair(_ left: String, _ right: String, path: String = "SKILL.md") -> CopyPair {
        let rows = [SplitRow(header: nil, left: SplitCell(number: 1, text: left, kind: .removed, missingNewline: false),
                             right: SplitCell(number: 1, text: right, kind: .added, missingNewline: false))]
        return CopyPair(files: [CopyPair.File(path: path, statusText: "Changed", symbol: "plusminus.circle",
                                              missing: nil, body: .split(rows))],
                        unchangedCount: 0, truncatedNote: nil)
    }

    @Test func compare_notice_shows_only_with_hidden_characters() {
        #expect(pair("run it", "run it now").hiddenCharactersNotice == nil)
        #expect(pair("run it", "run it\r").hiddenCharactersNotice == nil)
        let notice = Copy.text(.compareHiddenCharacters)
        #expect(notice == "This comparison contains hidden characters. They are shown as codes like ⟨U+202E⟩.")
        #expect(pair("run it", "run \u{202E}ti").hiddenCharactersNotice == notice)
        #expect(pair("\u{200B}run it", "run it").hiddenCharactersNotice == notice)
        #expect(pair("a", "b", path: "evil\u{202E}dm.md").hiddenCharactersNotice == notice)
        let link = CopyPair(files: [CopyPair.File(path: "x", statusText: "Changed", symbol: "s", missing: nil,
                                                  body: .message(.link(here: "/tmp/a\u{2067}", other: "")))],
                            unchangedCount: 0, truncatedNote: nil)
        #expect(link.hiddenCharactersNotice == notice)
    }

    @Test func report_shows_codes_like_the_screen() {
        #expect(ReportBuilder.escape("evil\u{202E}txt") == "evil⟨U+202E⟩txt")
        #expect(ReportBuilder.escape("a\u{2066}b\u{200B}c") == "a⟨U+2066⟩b⟨U+200B⟩c")
        #expect(ReportBuilder.escape("a\u{1}b") == "a⟨U+0001⟩b")
        // Tab and newline still read as a space in a table cell; HTML characters are still entities.
        #expect(ReportBuilder.escape("a\tb\nc<") == "a b c&lt;")
    }

    @Test func table_cells_show_escapes() {
        let item = makeItem(kind: .skill, name: "notes\u{202E}dm.exe")
        let rows = ResultsSections.rows(Inventory(schema: 1, runnerVersion: "x", scannedAt: "x", items: [item]),
                                        managementAllowed: true)
        #expect(TableCellValue.name(rows[0].name, symbol: "s").shown == .name("notes⟨U+202E⟩dm.exe", symbol: "s"))
        #expect(TableCellValue.text(rows[0].path, secondary: true, truncation: .byTruncatingMiddle).shown
                == .text("~/x/notes⟨U+202E⟩dm.exe", secondary: true, truncation: .byTruncatingMiddle))
        #expect(TableCellValue.status(StatusWord(word: "a\u{200B}", tone: .bad)).shown
                == .status(StatusWord(word: "a⟨U+200B⟩", tone: .bad)))
        // The path the app opens is untouched.
        #expect(rows[0].path == "~/x/notes\u{202E}dm.exe")
    }

    /// Escaping a whole displayed string is safe because no app string holds a hidden character.
    @Test func copy_strings_hold_no_hidden_characters() {
        for key in CopyKey.allCases {
            #expect(VisibleText.escaped(Copy.text(key)) == Copy.text(key), "\(key)")
        }
    }
}
