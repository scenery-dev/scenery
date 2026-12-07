import Foundation

/// The runner's one-sentence confirmations ("Turned writing on in every client.") are not repeated to the
/// user; anything longer says something more (a part left out, files kept for the user) and is shown as written.
public enum RunnerMessage {
    /// After trimming, the text has sentence-ending punctuation followed by more text.
    public static func saysMore(_ message: String) -> Bool {
        let t = message.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.range(of: #"[.!?]\s+\S"#, options: .regularExpression) != nil
    }
}
