import Foundation

/// How a status dot is drawn. `none` = no dot, secondary text.
public enum StatusTone: Equatable, CaseIterable { case ok, cue, bad, busy, idle, none }

/// One typed status: a word and the dot tone that goes with it.
public struct StatusWord: Equatable {
    public let word: String
    public let tone: StatusTone

    public init(word: String, tone: StatusTone) {
        self.word = word
        self.tone = tone
    }
}

/// The Check column's words.
public enum CheckWord {
    public static func make(_ verdict: CheckVerdict) -> StatusWord {
        switch verdict {
        case .fail(.critical): return StatusWord(word: Copy.text(.checkCritical), tone: .bad)
        case .fail(.warning): return StatusWord(word: Copy.text(.checkWarning), tone: .cue)
        case .none: return StatusWord(word: Copy.text(.checkNoFindings), tone: .none)
        case .notChecked: return StatusWord(word: Copy.text(.checkNotChecked), tone: .busy)
        }
    }
}
