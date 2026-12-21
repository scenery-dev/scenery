import Foundation

/// Hidden characters shown as codes (`⟨U+202E⟩`), so the text on screen and in the saved report is the text an
/// agent reads. Covered: the bidi controls (U+202A-202E, U+2066-2069, U+200E, U+200F, U+061C), the zero-width
/// characters (U+200B-200D, U+2060, U+FEFF), the line and paragraph separators (U+2028, U+2029) and every other
/// control or format character (general category Cc or Cf, which includes the Unicode tag characters), except tab
/// and newline.
///
/// The zero-width joiner (U+200D): `escaped` (names, paths, descriptions, findings) keeps it inside an emoji
/// sequence (an emoji on both sides, as in a family emoji) and shows it as a code anywhere else; `escapedLine`
/// (diff lines) always shows it as a code.
public enum VisibleText {
    /// For a runner-provided name, path, description or finding text.
    public static func escaped(_ text: String) -> String {
        render(text, keepEmojiJoiner: true, lineEnd: false).text
    }

    /// For one line of a diff: every hidden character is a code, the zero-width joiner too. A carriage return
    /// that ends the line (CRLF) is shown as ␍ instead, so a line-ending change can be seen.
    public static func escapedLine(_ text: String) -> String {
        render(text, keepEmojiJoiner: false, lineEnd: true).text
    }

    /// `escapedLine`, with `ranges` (UTF-16 offsets into `text`) moved to the same characters in the result. A
    /// range that covers a hidden character covers its whole code.
    public static func escapedLine(_ text: String, ranges: [Range<Int>]) -> (text: String, ranges: [Range<Int>]) {
        let r = render(text, keepEmojiJoiner: false, lineEnd: true)
        let last = r.map.count - 1
        let moved = ranges.map { range -> Range<Int> in
            let lo = r.map[min(max(range.lowerBound, 0), last)]
            let hi = r.map[min(max(range.upperBound, 0), last)]
            return lo..<max(lo, hi)
        }
        return (r.text, moved)
    }

    /// Whether `escapedLine` shows any code in `text` (a trailing ␍ is not one).
    public static func hasHidden(_ text: String) -> Bool {
        let scalars = Array(text.unicodeScalars)
        return scalars.indices.contains { i in
            isHidden(scalars[i]) && !(scalars[i] == "\r" && i == scalars.count - 1)
        }
    }

    /// The code for one scalar.
    public static func code(_ scalar: Unicode.Scalar) -> String {
        "⟨U+" + String(format: "%04X", scalar.value) + "⟩"
    }

    static func isHidden(_ u: Unicode.Scalar) -> Bool {
        if u == "\t" || u == "\n" { return false }
        switch u.value {
        case 0x2028, 0x2029: return true
        default: break
        }
        switch u.properties.generalCategory {
        case .control, .format: return true
        default: return false
        }
    }

    /// An emoji for the joiner rule: a scalar outside ASCII that Unicode marks as emoji.
    private static func isEmoji(_ u: Unicode.Scalar) -> Bool { u.value > 0x7F && u.properties.isEmoji }

    /// A scalar that may sit between an emoji and its joiner: a variation selector or a skin tone.
    private static func isEmojiModifier(_ u: Unicode.Scalar) -> Bool {
        (0xFE00...0xFE0F).contains(u.value) || (0x1F3FB...0x1F3FF).contains(u.value)
    }

    /// The rendered text, and for each UTF-16 offset of `text` (and its end) the offset in the result.
    private static func render(_ text: String, keepEmojiJoiner: Bool,
                               lineEnd: Bool) -> (text: String, map: [Int]) {
        let scalars = Array(text.unicodeScalars)
        var out = String.UnicodeScalarView()
        var map: [Int] = []
        var at = 0
        for (i, u) in scalars.enumerated() {
            let piece: String
            if lineEnd, u == "\r", i == scalars.count - 1 {
                piece = "\u{240D}"
            } else if !isHidden(u) {
                piece = String(u)
            } else if keepEmojiJoiner, u.value == 0x200D, joinsEmoji(scalars, i) {
                piece = String(u)
            } else {
                piece = code(u)
            }
            for _ in 0..<u.utf16.count { map.append(at) }
            out.append(contentsOf: piece.unicodeScalars)
            at += piece.utf16.count
        }
        map.append(at)
        return (String(out), map)
    }

    /// The joiner at `i` has an emoji before it (variation selectors and skin tones skipped) and one after it.
    private static func joinsEmoji(_ scalars: [Unicode.Scalar], _ i: Int) -> Bool {
        var j = i - 1
        while j >= 0, isEmojiModifier(scalars[j]) { j -= 1 }
        guard j >= 0, isEmoji(scalars[j]), i + 1 < scalars.count else { return false }
        return isEmoji(scalars[i + 1])
    }
}

extension CopyPair {
    /// The one-line notice above a diff whose lines, file names or link targets hold hidden characters; nil when
    /// none do.
    public var hiddenCharactersNotice: String? {
        hasHiddenCharacters ? Copy.text(.compareHiddenCharacters) : nil
    }

    var hasHiddenCharacters: Bool {
        files.contains { file in
            if VisibleText.hasHidden(file.path) { return true }
            switch file.body {
            case .split(let rows):
                return rows.contains { row in
                    [row.left, row.right].contains { $0.map { VisibleText.hasHidden($0.text) } ?? false }
                }
            case .message(.link(let here, let other)):
                return VisibleText.hasHidden(here) || VisibleText.hasHidden(other)
            case .message:
                return false
            }
        }
    }
}
