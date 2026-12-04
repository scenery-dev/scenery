import Foundation

/// One finding from the inventory JSON, as the detail page shows it.
public struct DetailFinding: Equatable {
    public let ruleId: String
    public let severity: Severity
    /// "critical", "high" or "finding" (an unknown severity).
    public let severityLabel: String
    public let message: String
    /// The runner's `location` (for example `SKILL.md:5`); empty when it gave none.
    public let location: String
}

/// Everything the detail page of one item shows.
public struct DetailPresentation: Equatable, Identifiable {
    public let id: String
    public let name: String
    public let kindLabel: String
    public let clientLabel: String
    /// `~`-masked.
    public let path: String
    public let verdict: CheckVerdict
    public let checkTone: CheckTone
    /// The same sentence the row used to show.
    public let checkText: String
    /// Highest severity first, the runner's order within a severity.
    public let findings: [DetailFinding]
    /// Why the item was not fully checked, or not checked at all; nil when it was.
    public let notFullyCheckedNote: String?
    /// The basic check's scope disclaimer.
    public let scopeNote: String
    public let stateText: String
    public let stateControl: StateControl
    public let actions: [RowAction]
    public let moreActions: [RowAction]
}

public enum DetailPresenter {
    public static func make(_ item: InventoryItem, managementAllowed: Bool, actionsAllowed: Bool = true) -> DetailPresentation {
        let row = RowPresenter.make(item, managementAllowed: managementAllowed, actionsAllowed: actionsAllowed)
        func rank(_ s: Severity) -> Int { s == .critical ? 2 : (s == .high ? 1 : 0) }
        let findings = item.check.findings.enumerated()
            .sorted { rank($0.element.severity) != rank($1.element.severity)
                ? rank($0.element.severity) > rank($1.element.severity) : $0.offset < $1.offset }
            .map { pair -> DetailFinding in
                let f = pair.element
                return DetailFinding(
                    ruleId: f.ruleId, severity: f.severity,
                    severityLabel: f.severity == .unknown ? Copy.text(.checkFinding) : f.severity.rawValue,
                    message: f.message, location: f.location)
            }
        var note: String?
        switch item.check.status {
        case .incomplete:
            note = item.check.filesSkipped > 0
                ? Copy.format(.detailSkippedFiles, item.check.filesSkipped, item.check.filesChecked + item.check.filesSkipped)
                : Copy.text(.checkIncomplete)
        case .notChecked, .unknown:
            note = Copy.text(.detailNotChecked)
        case .noKnownIndicators, .findings:
            note = nil
        }
        return DetailPresentation(
            id: item.id, name: item.name, kindLabel: row.kindLabel, clientLabel: ResultsSections.clientTitle(item.client),
            path: item.path, verdict: row.verdict, checkTone: row.checkTone, checkText: row.checkText,
            findings: findings, notFullyCheckedNote: note, scopeNote: Copy.text(.basicCheckScope),
            stateText: row.stateText, stateControl: row.stateControl, actions: row.actions, moreActions: row.moreActions)
    }
}
