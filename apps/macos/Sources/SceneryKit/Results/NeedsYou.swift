import Foundation

/// Which tools need the user, by the ids in `scenery sync attention` (`ActionNeeded` builds the Action needed list
/// from it).
///
/// Source of truth: the ids in `scenery sync attention`. The inventory alone cannot decide it: a skill that is
/// `turned_off` looks the same whether the user or the check turned it off (the runner tells them apart from
/// its own database, `prev_value.by`, which `inventory --json` does not carry), and attention leaves out the
/// user's own. Attention ids are inventory ids, so a merged row (the copies of one tool) needs the user when any
/// of its copies is listed.
public enum NeedsYou {
    /// The tools (merged rows) the attention items stand for, as `ResultsSections.toolKey`s. An item the
    /// inventory does not list falls back to its kind and name; a protected one the app does not list
    /// (`ResultsSections.isListed`) is left out.
    public static func toolKeys(_ attention: [SyncAttentionItem], in inventory: Inventory?) -> Set<String> {
        let byID = Dictionary((inventory?.items ?? []).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        var keys = Set<String>()
        for item in attention {
            if let known = byID[item.id] {
                if ResultsSections.isListed(known) { keys.insert(ResultsSections.toolKey(known)) }
            } else {
                keys.insert([item.kind.rawValue, item.name, ""].joined(separator: "\u{1F}"))
            }
        }
        return keys
    }

    /// How many tools need the user: the number in the menu and beside the sidebar row.
    public static func count(_ attention: [SyncAttentionItem], in inventory: Inventory?) -> Int {
        toolKeys(attention, in: inventory).count
    }
}
