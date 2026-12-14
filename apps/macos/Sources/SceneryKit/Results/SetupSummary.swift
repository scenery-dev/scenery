import Foundation

/// The short message about what Scenery did on this Mac: one sentence, plus one more with counts only.
/// The notice after a run and the Settings page use the same words.
public enum SetupSummary {
    /// "Scenery now manages 12 skills. The originals are backed up." then, only when there are any,
    /// "2 have findings. 1 needs your choice." Nothing at all to say gives "not managing any skills yet".
    public static func message(managed: Int, withFindings: Int, needsChoice: Int) -> String {
        var parts: [String] = []
        switch managed {
        case 0: parts.append(Copy.text(withFindings + needsChoice == 0 ? .setupNone : .setupCheckedOnly))
        case 1: parts.append(Copy.text(.setupManagedOne))
        default: parts.append(Copy.format(.setupManagedMany, managed))
        }
        if withFindings == 1 { parts.append(Copy.text(.setupFindingsOne)) }
        else if withFindings > 1 { parts.append(Copy.format(.setupFindingsMany, withFindings)) }
        if needsChoice == 1 { parts.append(Copy.text(.setupNeedsChoiceOne)) }
        else if needsChoice > 1 { parts.append(Copy.format(.setupNeedsChoiceMany, needsChoice)) }
        return parts.joined(separator: " ")
    }

    /// The last run's report, cut down to what is still true.
    public static func message(_ report: AdoptionReport) -> String {
        message(managed: report.adopted.count, withFindings: report.withFindings.count,
                needsChoice: report.needsChoice.count)
    }

    /// From the saved scan alone (the report is kept in memory only): skills Scenery manages, tools with a check
    /// finding, and skills still waiting for a choice (tools, not copies).
    public static func message(_ inventory: Inventory) -> String {
        let attention = attention(inventory)
        let skills = ResultsSections.visible(inventory).items.filter { $0.kind == .skill }
        return message(managed: Set(skills.filter { $0.state == .managed }.map(ResultsSections.toolKey)).count,
                       withFindings: attention.withFindings.count, needsChoice: attention.needsChoice.count)
    }

    /// The tools behind the counts, by name, so the notice and Settings can link to each one's page.
    public static func attention(_ report: AdoptionReport) -> SetupAttention {
        SetupAttention(needsChoice: report.needsChoice, withFindings: report.withFindings)
    }

    /// The same from the saved scan, with the filters `message(_ inventory:)` counts by.
    public static func attention(_ inventory: Inventory) -> SetupAttention {
        let items = ResultsSections.visible(inventory).items
        func tools(_ keep: (InventoryItem) -> Bool) -> [ReportTool] {
            ResultsSections.groups(items.filter(keep)).map { ReportTool(ids: $0.map(\.id), name: $0[0].name) }
        }
        return SetupAttention(needsChoice: tools { $0.kind == .skill && $0.state == .unmanaged },
                              withFindings: tools { !$0.check.findings.isEmpty })
    }
}

/// The tools that want a look from the user: copies that differ (a choice to make) and tools with check findings
/// (they are on; Action needed lists them).
public struct SetupAttention: Equatable {
    public var needsChoice: [ReportTool]
    public var withFindings: [ReportTool]
    public var isEmpty: Bool { needsChoice.isEmpty && withFindings.isEmpty }

    public init(needsChoice: [ReportTool], withFindings: [ReportTool]) {
        self.needsChoice = needsChoice
        self.withFindings = withFindings
    }

    /// How many names a list shows before "and N more".
    public static let shown = 5
}
