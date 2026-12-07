import Foundation

/// The short message about what Scenery did on this Mac: one sentence, plus one more with counts only.
/// The notice after a run and the Settings page use the same words.
public enum SetupSummary {
    /// "Scenery now manages 12 skills. The originals are backed up." then, only when there are any,
    /// "2 were turned off by the check. 1 needs your choice." Nothing at all to say gives "not managing any skills yet".
    public static func message(managed: Int, turnedOff: Int, needsChoice: Int) -> String {
        var parts: [String] = []
        switch managed {
        case 0: parts.append(Copy.text(turnedOff + needsChoice == 0 ? .setupNone : .setupCheckedOnly))
        case 1: parts.append(Copy.text(.setupManagedOne))
        default: parts.append(Copy.format(.setupManagedMany, managed))
        }
        if turnedOff == 1 { parts.append(Copy.text(.setupTurnedOffOne)) }
        else if turnedOff > 1 { parts.append(Copy.format(.setupTurnedOffMany, turnedOff)) }
        if needsChoice == 1 { parts.append(Copy.text(.setupNeedsChoiceOne)) }
        else if needsChoice > 1 { parts.append(Copy.format(.setupNeedsChoiceMany, needsChoice)) }
        return parts.joined(separator: " ")
    }

    /// The last run's report, cut down to what is still true.
    public static func message(_ report: AdoptionReport) -> String {
        message(managed: report.adopted.count, turnedOff: report.turnedOff.count, needsChoice: report.needsChoice.count)
    }

    /// From the saved scan alone (the report is kept in memory only): skills Scenery manages, skills it turned
    /// off after they failed the check, and skills still waiting for a choice (tools, not copies).
    public static func message(_ inventory: Inventory) -> String {
        let skills = ResultsSections.visible(inventory).items.filter { $0.kind == .skill }
        func count(_ keep: (InventoryItem) -> Bool) -> Int {
            Set(skills.filter(keep).map(ResultsSections.toolKey)).count
        }
        return message(managed: count { $0.state == .managed },
                       turnedOff: count { $0.state == .disabled && !$0.check.findings.isEmpty },
                       needsChoice: count { $0.state == .unmanaged })
    }
}
