import Foundation

/// One AI client's line on the plugin install card, the result after an install, or an installed plugin's page.
public struct ClientLine: Equatable, Identifiable {
    public let id: ClientID
    public let title: String
    /// What happens (or happened) in this client, in plain words.
    public let status: String
    /// Muted lines under it: parts left out, and why.
    public let detail: [String]
    /// Things the user should know before installing: hooks that run, MCP servers that start.
    public let discloses: [String]
    /// A quiet line: nothing to install yet, not on this Mac. Never an error.
    public let muted: Bool
}

public enum PluginCardPresenter {
    /// The install card: one line per client, in the runner's order.
    public static func planLines(_ plan: PluginPlan) -> [ClientLine] {
        plan.clients.map { c in
            let (status, muted) = planStatus(c)
            let detail: [String] = c.summary == .notOnThisMac ? [] : skipLines(c.parts)
            return ClientLine(id: c.client, title: c.client.title, status: status, detail: detail,
                              discloses: discloses(hooks: c.runsHooks, mcp: c.startsMcp), muted: muted)
        }
    }

    /// Right after an install or update: one line per client.
    public static func resultLines(_ results: [ClientResult]) -> [ClientLine] {
        results.map { r in
            let status: String
            var muted = false
            switch r.result {
            case "installed": status = Copy.text(.pluginResultInstalled)
            case "partial": status = Copy.text(.pluginResultPartial)
            case "failed": status = Copy.format(.pluginResultFailed, r.message)
            case "skipped":
                muted = true
                switch r.reason {
                case "nothing_yet": status = Copy.text(.planNothingYet)
                case "client_absent": status = Copy.text(.planNotOnThisMac)
                default: status = r.message.isEmpty ? Copy.text(.planBlockedFallback) : r.message
                }
            default: status = r.message
            }
            let detail = r.reason == "client_absent" ? [] : skipLines(r.skipped)
            return ClientLine(id: r.client, title: r.client.title, status: status, detail: detail, discloses: [], muted: muted)
        }
    }

    /// An installed plugin's detail page: the clients it is installed in.
    public static func installedLines(_ clients: [InventoryClient]) -> [ClientLine] {
        clients.map { c in
            let status: String
            if c.result == "partial" { status = Copy.text(.pluginResultPartial) }
            else if !c.enabled { status = Copy.text(.pluginClientOff) }
            else { status = Copy.text(.planInstalled) }
            return ClientLine(id: c.client, title: c.client.title, status: status, detail: skipLines(c.skipped),
                              discloses: [], muted: false)
        }
    }

    // MARK: Pieces

    private static func planStatus(_ c: ClientPlan) -> (String, Bool) {
        switch c.summary {
        case .everything: return (Copy.text(.planEverything), false)
        case .skillsOnly: return (Copy.text(.planSkillsOnly), false)
        case .someParts:
            var kinds: [String] = []
            for p in c.parts where !p.isSkipped {
                let t = kindTitle(p.kind)
                if !kinds.contains(t) { kinds.append(t) }
            }
            return (kinds.isEmpty ? Copy.text(.planSkillsOnly) : kinds.joined(separator: ", "), false)
        case .nothingYet: return (Copy.text(.planNothingYet), true)
        case .notOnThisMac: return (Copy.text(.planNotOnThisMac), true)
        case .blocked:
            let m = c.blocked?.message ?? ""
            return (m.isEmpty ? Copy.text(.planBlockedFallback) : m, false)
        case .installed: return (Copy.text(.planInstalled), false)
        // A summary this app does not know is shown quietly, never as a failure.
        case .unknown: return (Copy.text(.planNothingYet), true)
        }
    }

    /// Hooks and MCP servers the plugin would start: always said, never hidden behind a count alone.
    private static func discloses(hooks: [HookPart], mcp: [McpPart]) -> [String] {
        var out: [String] = []
        if !hooks.isEmpty {
            let commands = hooks.reduce(0) { $0 + $1.commands.count }
            let n = commands > 0 ? commands : hooks.count
            out.append(n == 1 ? Copy.text(.planRunsOneHook) : Copy.format(.planRunsHooks, n))
        }
        for m in mcp { out.append(Copy.format(.planStartsMcp, m.name, m.command)) }
        return out
    }

    /// One muted line per kind and reason for the parts left out; `client_absent` and `blocked` say nothing
    /// here (the status line does). A client that reads the shared skills folder unconfirmed says so once.
    private static func skipLines(_ parts: [PartPlan]) -> [String] {
        var lines: [String] = []
        var seen = Set<String>()
        for p in parts where p.isSkipped {
            guard let reason = p.reason, reason != "client_absent", reason != "blocked" else { continue }
            let line: String
            let key: String
            switch reason {
            case "installed_alone":
                line = Copy.format(.partInstalledAlone, p.name)
                key = reason + "|" + p.name
            case "not_yet":
                line = Copy.format(.partNotYet, kindTitle(p.kind))
                key = reason + "|" + p.kind
            case "no_client_support":
                line = Copy.format(.partNoClientSupport, kindTitle(p.kind))
                key = reason + "|" + p.kind
            default:
                line = Copy.format(.partSkippedOther, kindTitle(p.kind))
                key = reason + "|" + p.kind
            }
            if seen.insert(key).inserted { lines.append(line) }
        }
        if parts.contains(where: { $0.note == "unconfirmed" }) { lines.append(Copy.text(.partUnconfirmed)) }
        return lines
    }

    /// The plural heading of a part kind (an unknown kind is shown as the runner wrote it).
    static func kindTitle(_ kind: String) -> String {
        switch kind {
        case "skill": return Copy.text(.pluginPartKindSkills)
        case "command": return Copy.text(.pluginPartKindCommands)
        case "agent": return Copy.text(.pluginPartKindAgents)
        case "hook": return Copy.text(.pluginPartKindHooks)
        case "mcp_server": return Copy.text(.pluginPartKindMcp)
        default: return kind.replacingOccurrences(of: "_", with: " ")
        }
    }
}
