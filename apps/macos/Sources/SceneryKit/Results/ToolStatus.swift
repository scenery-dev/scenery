import Foundation

/// The typed Status word of a tool, free and Teams, and where its copies are. Pure: the model decides what
/// "not added yet", "copies differ" and "removed, Undo still offered" are and hands the answers in.
public enum ToolStatus {
    /// A tool removed this session with its Undo still offered.
    public static var removed: StatusWord { StatusWord(word: Copy.text(.removedState), tone: .idle) }

    private static func make(_ key: CopyKey, _ tone: StatusTone) -> StatusWord {
        StatusWord(word: Copy.text(key), tone: tone)
    }

    /// Free mode, first match wins.
    public static func free(_ item: InventoryItem, notAddedYet: Bool, copiesDiffer: Bool,
                            removedPendingUndo: Bool) -> StatusWord {
        if removedPendingUndo { return removed }
        // Free never runs an MCP server.
        if item.kind == .mcp { return make(.statusListedOnlyWord, .idle) }
        if item.state == .disabled { return make(.statusTurnedOffWord, .idle) }
        if item.kind == .plugin, item.enabled == false { return make(.statusTurnedOffWord, .idle) }
        if item.kind == .skill, notAddedYet {
            return copiesDiffer ? make(.statusHeldWord, .cue) : make(.statusNotAddedWord, .cue)
        }
        return make(.statusInstalledWord, .ok)
    }

    /// Teams mode, from the item's sync state. No sync state (or one this app does not know) is an empty word.
    public static func teams(_ sync: ItemSync?, item: InventoryItem, removedPendingUndo: Bool) -> StatusWord {
        if removedPendingUndo { return removed }
        // A plugin Scenery installed that was switched off in Claude Code.
        if ResultsSections.isSwitchedOffSceneryPlugin(item) { return make(.statusTurnedOffWord, .idle) }
        return teams(sync)
    }

    /// Teams mode, from the sync state alone (an item the last scan does not list).
    public static func teams(_ sync: ItemSync?) -> StatusWord {
        guard let sync else { return empty }
        switch sync.state {
        case .synced, .approved: return make(.statusInstalledWord, .ok)
        case .tracked: return make(.statusLocalWord, .idle)
        case .notSent: return make(.statusSyncingWord, .busy)
        case .inReview: return make(.statusWaitingForITWord, .busy)
        case .held: return make(.statusHeldWord, .cue)
        case .failed:
            // The security check refused it: it waits for the user. Any other failure is the runner's to retry.
            return sync.reason == "scan_rejected" || sync.reason == "secrets_detected"
                ? make(.statusHeldWord, .cue) : make(.statusSyncingWord, .busy)
        case .rejected: return make(.statusRejectedWord, .bad)
        case .blocked: return make(.statusRevokedWord, .bad)
        case .turnedOff: return make(.statusTurnedOffWord, .idle)
        case .unknown: return empty
        }
    }

    public static var empty: StatusWord { StatusWord(word: "", tone: .none) }

    /// Worst first: the status a merged row (copies in several clients) shows.
    static func rank(_ status: StatusWord) -> Int {
        let order: [CopyKey] = [.statusHeldWord, .statusRevokedWord, .statusNotAddedWord, .statusRejectedWord,
                                .statusWaitingForITWord, .statusTurnedOffWord, .statusSyncingWord, .statusLocalWord,
                                .statusListedOnlyWord, .statusInstalledWord]
        guard let at = order.firstIndex(where: { Copy.text($0) == status.word }) else { return -1 }
        return order.count - at
    }

    /// "Shared", "Claude Code", or "2 places".
    public static func whereText(copies: [InventoryItem]) -> String {
        if copies.count > 1 { return Copy.format(.wherePlaces, copies.count) }
        return copies.first.map { ResultsSections.clientTitle($0.client) } ?? ""
    }
}
