import Foundation
import SceneryKit
import Testing

struct WordDiffTests {
    private func slice(_ s: String, _ r: Range<Int>) -> String {
        let u = Array(s.utf16)
        return String(decoding: u[r], as: UTF16.self)
    }

    @Test func changedWord() {
        let old = "The Claude Code copy of notes."
        let new = "The shared copy of notes."
        let d = WordDiff.changed(old: old, new: new)
        #expect(d.old.map { slice(old, $0) } == ["Claude Code"])
        #expect(d.new.map { slice(new, $0) } == ["shared"])
    }

    @Test func identical() {
        let d = WordDiff.changed(old: "same line here", new: "same line here")
        #expect(d.old.isEmpty && d.new.isEmpty)
    }

    @Test func allDifferent() {
        let old = "alpha beta"
        let new = "gamma delta epsilon"
        let d = WordDiff.changed(old: old, new: new)
        #expect(d.old == [0..<old.utf16.count])
        #expect(d.new == [0..<new.utf16.count])
    }

    @Test func insertionOnlyTintsTheAddedSide() {
        let d = WordDiff.changed(old: "a b", new: "a x b")
        #expect(d.old.isEmpty)
        #expect(d.new.map { slice("a x b", $0) } == ["x"])
    }

    @Test func offsetsCountUTF16Units() {
        let old = "\u{1F600} one two"
        let new = "\u{1F600} uno two"
        let d = WordDiff.changed(old: old, new: new)
        #expect(d.old.map { slice(old, $0) } == ["one"])
        #expect(d.new.map { slice(new, $0) } == ["uno"])
    }
}

extension WordDiffTests {
    @Test func crlfEndingIsNotAWord() {
        let old = "keep this\r"
        let new = "keep that\r"
        let d = WordDiff.changed(old: old, new: new)
        #expect(d.old == [5..<9] && d.new == [5..<9], "only the last word differs, the carriage return is whitespace")
        #expect(WordDiff.changed(old: "same\r", new: "same").old.isEmpty)
    }

    @Test func whitespaceOnlyChangeTintsNothing() {
        let d = WordDiff.changed(old: "a  b", new: "a b")
        #expect(d.old.isEmpty && d.new.isEmpty)
        let tabs = WordDiff.changed(old: "a\tb", new: "a b")
        #expect(tabs.old.isEmpty && tabs.new.isEmpty)
    }

    @Test func veryLongLine() {
        let words = (0..<20_000).map { "w\($0)" }
        let old = words.joined(separator: " ")
        var changed = words
        changed[10_000] = "CHANGED"
        let new = changed.joined(separator: " ")
        let d = WordDiff.changed(old: old, new: new)
        #expect(d.old.count == 1 && d.new.count == 1)
        let u = Array(new.utf16)
        #expect(String(decoding: u[d.new[0]], as: UTF16.self) == "CHANGED")
    }
}
