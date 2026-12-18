import Foundation

/// Which words of two similar lines differ, so a diff can tint them more strongly than the rest of the line.
public enum WordDiff {
    /// Character ranges (in UTF-16 offsets) of the words that differ between two lines; equal prefix and suffix words excluded.
    /// Each side has at most one range (from its first to its last differing word), and none when that side has no
    /// word of its own (a pure insertion or deletion, or identical lines).
    public static func changed(old: String, new: String) -> (old: [Range<Int>], new: [Range<Int>]) {
        let a = words(old), b = words(new)
        let oldUnits = Array(old.utf16), newUnits = Array(new.utf16)
        func same(_ x: Range<Int>, _ y: Range<Int>) -> Bool { oldUnits[x] == newUnits[y] }
        var prefix = 0
        while prefix < a.count, prefix < b.count, same(a[prefix], b[prefix]) { prefix += 1 }
        var suffix = 0
        while suffix < a.count - prefix, suffix < b.count - prefix,
              same(a[a.count - 1 - suffix], b[b.count - 1 - suffix]) { suffix += 1 }
        func span(_ w: [Range<Int>]) -> [Range<Int>] {
            let mid = w[prefix..<(w.count - suffix)]
            guard let first = mid.first, let last = mid.last else { return [] }
            return [first.lowerBound..<last.upperBound]
        }
        return (span(a), span(b))
    }

    /// Runs of non-whitespace, as UTF-16 offset ranges.
    private static func words(_ s: String) -> [Range<Int>] {
        var out: [Range<Int>] = []
        var start: Int?
        for (i, u) in s.utf16.enumerated() {
            let space = u == 0x20 || u == 0x09 || u == 0x0A || u == 0x0D
            if space {
                if let st = start { out.append(st..<i); start = nil }
            } else if start == nil {
                start = i
            }
        }
        if let st = start { out.append(st..<s.utf16.count) }
        return out
    }
}
