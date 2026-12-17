import Testing
@testable import SceneryKit

struct StatusWordTests {
    @Test func checkWords() {
        #expect(CheckWord.make(.fail(.critical)) == StatusWord(word: "Critical", tone: .bad))
        #expect(CheckWord.make(.fail(.warning)) == StatusWord(word: "Warning", tone: .cue))
        #expect(CheckWord.make(.none) == StatusWord(word: "No findings", tone: .none))
        #expect(CheckWord.make(.notChecked) == StatusWord(word: "Not checked", tone: .busy))
    }

    @Test func noBannedCheckWords() {
        let verdicts: [CheckVerdict] = [.none, .fail(.critical), .fail(.warning), .notChecked]
        for verdict in verdicts {
            let word = CheckWord.make(verdict).word
            #expect(word != "Passed" && word != "Safe")
        }
    }
}
