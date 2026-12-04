import Foundation

/// `turnOff` / `turnOn` are the user-facing Disable / Enable (identifiers kept).
/// `details` is never in `RowPresentation.actions`; it only heads `moreActions`.
public enum RowAction: Equatable { case manage, turnOff, turnOn, remove, shareWithTeam, teamsFeature, details }

public enum VerdictSeverity: Equatable { case warning, critical }

/// The Check column: a short verdict. The sentence lives on the detail page.
public enum CheckVerdict: Equatable {
    /// No findings: nothing is shown in the Check column.
    case none
    case fail(VerdictSeverity)
    case notChecked

    public init(_ tone: CheckTone) {
        switch tone {
        case .neutral: self = .none
        case .warning: self = .fail(.warning)
        case .critical: self = .fail(.critical)
        case .muted: self = .notChecked
        }
    }

    /// What VoiceOver says: "Fail, critical", "Fail, warning" or "Not checked"; empty for `.none`.
    public var accessibilityLabel: String {
        switch self {
        case .none: return ""
        case .fail(let severity):
            return Copy.text(severity == .critical ? .verdictFailCritical : .verdictFailWarning)
        case .notChecked: return Copy.text(.verdictNotChecked)
        }
    }

    /// "Fail" or "Not checked"; empty for `.none` (show nothing).
    public var label: String {
        switch self {
        case .none: return ""
        case .fail: return Copy.text(.verdictFail)
        case .notChecked: return Copy.text(.verdictNotChecked)
        }
    }
}

/// The per-row state control: a button for what can be done, or a label.
public enum StateControl: Equatable {
    case manage
    case disable
    case enable
    /// No toggle. The text may be empty (nothing to say); the tone is for the chip.
    /// An MCP row's "Teams feature" label stays a clickable upgrade control (`RowAction.teamsFeature`).
    case label(String, ChipTone)
}

public enum CheckTone: Equatable { case neutral, warning, critical, muted }

/// One row of the results list, as text and the actions that may be offered.
public struct RowPresentation: Equatable, Identifiable {
    public let id: String
    public let name: String
    public let kindLabel: String
    public let path: String
    public let checkText: String
    public let checkTone: CheckTone
    public let stateText: String
    public let actions: [RowAction]
    public let verdict: CheckVerdict
    public let stateControl: StateControl
    /// For the "..." menu: always `.details` first, then `.shareWithTeam` (when offered), then `.remove` last (when offered).
    public let moreActions: [RowAction]
    /// The row is shown with findings (also when the check was incomplete).
    public var flagged: Bool { checkTone == .warning || checkTone == .critical }
}

public enum RowPresenter {
    /// `actionsAllowed` false offers nothing at all (an outdated runner on this Mac).
    public static func make(_ item: InventoryItem, managementAllowed: Bool, actionsAllowed: Bool = true) -> RowPresentation {
        let (checkText, tone) = check(item.check)
        let acts = actionsAllowed ? actions(item, managementAllowed: managementAllowed) : []
        let text = stateText(item)
        return RowPresentation(
            id: item.id, name: item.name, kindLabel: kindLabel(item.kind), path: item.path,
            checkText: checkText, checkTone: tone, stateText: text, actions: acts,
            verdict: CheckVerdict(tone), stateControl: stateControl(item, text: text, actions: acts),
            moreActions: [.details] + acts.filter { $0 == .shareWithTeam } + acts.filter { $0 == .remove })
    }

    private static func stateControl(_ item: InventoryItem, text: String, actions: [RowAction]) -> StateControl {
        if actions.contains(.manage) { return .manage }
        if actions.contains(.turnOff) { return .disable }
        if actions.contains(.turnOn) { return .enable }
        if actions.contains(.teamsFeature) { return .label(text, ChipTone(for: RowChipState.teamsFeature)) }
        let managed = [Copy.text(.stateManaged), Copy.text(.stateSynced)]
        return .label(text, ChipTone(for: managed.contains(text) ? RowChipState.managed : RowChipState.off))
    }

    private static func kindLabel(_ kind: ItemKind) -> String {
        switch kind {
        case .skill: return Copy.text(.kindSkill)
        case .plugin: return Copy.text(.kindPlugin)
        case .mcp: return Copy.text(.kindMcp)
        case .unknown: return Copy.text(.kindUnknown)
        }
    }

    static func check(_ check: CheckResult) -> (String, CheckTone) {
        // Any finding is a Fail, whatever the status string says.
        if !check.findings.isEmpty {
            return findingsText(check, notFullyChecked: [.incomplete, .notChecked, .unknown].contains(check.status))
        }
        switch check.status {
        case .noKnownIndicators:
            return (Copy.text(.checkNoIndicators), .neutral)
        case .findings:
            return findingsText(check, notFullyChecked: false)
        case .incomplete:
            // The runner says incomplete whenever a file was skipped, even
            // when other files had findings: those must still show.
            if check.findings.isEmpty { return (Copy.text(.checkIncomplete), .muted) }
            return findingsText(check, notFullyChecked: true)
        case .notChecked, .unknown:
            return (Copy.text(.checkNotChecked), .muted)
        }
    }

    static func findingsText(_ check: CheckResult, notFullyChecked: Bool) -> (String, CheckTone) {
        func rank(_ s: Severity) -> Int { s == .critical ? 2 : (s == .high ? 1 : 0) }
        // Highest severity first; the sort is stable.
        let sorted = check.findings.enumerated()
            .sorted { rank($0.element.severity) != rank($1.element.severity)
                ? rank($0.element.severity) > rank($1.element.severity) : $0.offset < $1.offset }
            .map(\.element)
        var worst = sorted.first?.severity ?? check.worst ?? .unknown
        if let w = check.worst, rank(w) > rank(worst) { worst = w }
        let label = worst == .unknown ? Copy.text(.checkFinding) : worst.rawValue
        var text = "⚑ " + label
        if let first = sorted.first { text += ": " + first.message }
        if sorted.count > 1 { text += Copy.format(.checkMore, sorted.count - 1) }
        if notFullyChecked { text += " · " + Copy.text(.checkIncompleteSuffix) }
        return (text, worst == .critical ? .critical : .warning)
    }

    private static func isTeamsFeature(_ item: InventoryItem) -> Bool {
        item.kind == .mcp || item.paidOnly
    }

    private static func stateText(_ item: InventoryItem) -> String {
        if item.protected { return Copy.text(.stateProtected) }
        if isTeamsFeature(item) { return Copy.text(.stateTeamsFeature) }
        switch item.kind {
        case .skill:
            switch item.state {
            case .managed: return Copy.text(.stateManaged)
            case .disabled: return Copy.text(.stateOff)
            case .synced: return Copy.text(.stateSynced)
            case .unmanaged, .unknown: return ""
            }
        case .plugin:
            var parts: [String] = []
            if let enabled = item.enabled {
                if enabled { parts.append(Copy.text(.stateOn)) }
                else if item.state == .disabled { parts.append(Copy.text(.stateOff)) }
                else { parts.append(Copy.text(.stateOffInClient)) }
            }
            if item.client != "claude-code" { parts.append(Copy.text(.stateListedOnly)) }
            return parts.joined(separator: " · ")
        case .mcp, .unknown:
            return ""
        }
    }

    private static func actions(_ item: InventoryItem, managementAllowed: Bool) -> [RowAction] {
        if item.protected { return [] }
        if isTeamsFeature(item) { return [.teamsFeature] }
        switch item.kind {
        case .skill:
            // Under a full runner only Enable (the runner's `enable`) is
            // left: Manage, Turn off, Remove and Share belong to sync.
            guard managementAllowed else { return item.state == .disabled ? [.turnOn] : [] }
            switch item.state {
            case .unmanaged: return [.manage]
            case .managed: return [.turnOff, .remove, .shareWithTeam]
            case .disabled: return [.turnOn, .remove]
            case .synced, .unknown: return []
            }
        case .plugin:
            guard item.client == "claude-code" else { return [] }
            // Turn on only undoes a Turn off by Scenery; a plugin switched off
            // in the client's own settings is the user's choice and is left as is.
            if item.state == .disabled { return [.turnOn] }
            return item.enabled == false ? [] : [.turnOff]
        case .mcp, .unknown:
            return []
        }
    }
}
