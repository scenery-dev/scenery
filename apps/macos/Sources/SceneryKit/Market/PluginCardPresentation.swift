import Foundation

/// One AI client's line on the plugin install card, the result after an install, or an installed plugin's page.
public struct ClientLine: Equatable, Identifiable {
    public let id: ClientID
    /// Unique among the lines of one list (two clients this app does not know share an `id`).
    public let key: String
    public let title: String
    /// What happens (or happened) in this client, in plain words.
    public let status: String
    /// Muted lines under it: parts left out, and why.
    public let detail: [String]
    /// Things the user should know before installing: hooks that run, MCP and language servers that start, and
    /// anything else the plugin runs.
    public let disclosures: [Disclosure]
    /// A quiet line: nothing to install yet, not on this Mac. Never an error.
    public let muted: Bool
}

/// One thing a plugin would run: a headline ("Runs hooks on 2 events") and, under it, every command.
public struct Disclosure: Equatable {
    public let headline: String
    public let lines: [String]
}

extension ClientLine {
    /// The headlines and their command lines as one flat list, in reading order.
    public var discloses: [String] { disclosures.flatMap { [$0.headline] + $0.lines } }
}

/// The card's title and the one line under it. No intro once the plugin is installed or after a result.
public struct CardHeading: Equatable {
    public let title: String
    public let intro: String?
}

public enum PluginCardPresenter {
    /// The one button the card shows. An update that is waiting comes first: the runner refuses to install
    /// a plugin in more clients while a newer version is waiting. Otherwise the action the user came for
    /// when the card offers it, else the first one.
    public static func primaryAction(_ actions: [PluginCardAction], intent: PluginCardAction?) -> PluginCardAction? {
        if actions.contains(.update) { return .update }
        if let intent, actions.contains(intent) { return intent }
        return actions.first
    }

    /// The card lists the basic check's findings itself only while the plan lines are showing. In any
    /// other state (loading, failed, a result) the page's own findings card keeps them visible.
    public static func showsFindings(planLoaded: Bool, resultsShowing: Bool, findings: Int) -> Bool {
        planLoaded && !resultsShowing && findings > 0
    }

    public static func heading(action: PluginCardAction?, resultsShowing: Bool) -> CardHeading {
        if resultsShowing { return CardHeading(title: Copy.text(.pluginResultsTitle), intro: nil) }
        switch action {
        case .install: return CardHeading(title: Copy.text(.pluginCardTitle), intro: Copy.text(.pluginCardIntro))
        case .update: return CardHeading(title: Copy.text(.pluginUpdateTitle), intro: Copy.text(.pluginUpdateIntro))
        case .finishInstall: return CardHeading(title: Copy.text(.pluginFinishTitle), intro: Copy.text(.pluginFinishIntro))
        case nil: return CardHeading(title: Copy.text(.pluginInstalledTitle), intro: nil)
        }
    }

    /// The SF Symbol every client line shows (the same neutral one for each: no brand marks). It is in SF
    /// Symbols 3, which is macOS 12.0 (the app's floor; checked against the symbol metadata on a Mac).
    public static let clientSymbol = "app.connected.to.app.below.fill"

    /// The card: one line per client, in the runner's order. On the Update card (`action == .update`) a client
    /// that is installed reads that it gets the new version, with what it would run beneath; a client in
    /// `missing` is not part of the update (Finish install adds it afterwards), so it shows no parts.
    public static func planLines(_ plan: PluginPlan, action: PluginCardAction? = nil,
                                 missing: [ClientID] = []) -> [ClientLine] {
        plan.clients.enumerated().map { index, c in
            let key = "\(index):\(c.client.rawValue)"
            let discloses = disclosures(for: c)
            if action == .update {
                if missing.contains(c.client) {
                    return ClientLine(id: c.client, key: key, title: c.client.title,
                                      status: Copy.text(.planNotPartOfUpdate), detail: [], disclosures: [], muted: true)
                }
                if c.installed || c.summary == .installed {
                    return ClientLine(id: c.client, key: key, title: c.client.title,
                                      status: Copy.text(.planGetsNewVersion), detail: skipLines(c.parts),
                                      disclosures: discloses, muted: false)
                }
            }
            let (status, muted) = planStatus(c)
            // A client that gets nothing is one quiet line.
            let detail: [String] = c.summary == .notOnThisMac || c.summary == .nothingYet ? [] : skipLines(c.parts)
            return ClientLine(id: c.client, key: key, title: c.client.title, status: status, detail: detail,
                              disclosures: discloses, muted: muted)
        }
    }

    private static func disclosures(for c: ClientPlan) -> [Disclosure] {
        discloses(hooks: c.runsHooks, mcp: c.startsMcp, lsp: c.startsLsp, also: c.alsoRuns)
    }

    /// Right after an install or update: one line per client.
    public static func resultLines(_ results: [ClientResult]) -> [ClientLine] {
        results.enumerated().map { index, r in
            let status: String
            var muted = false
            switch r.result {
            case "installed": status = Copy.text(.pluginResultInstalled)
            case "up_to_date": status = Copy.text(.pluginResultUpToDate); muted = true
            case "off": status = Copy.text(.pluginResultOff)
            case "on": status = Copy.text(.pluginResultOn)
            case "removed": status = Copy.text(.pluginResultRemoved)
            case "partial": status = Copy.text(.pluginResultPartial)
            case "failed":
                status = r.message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    ? Copy.text(.pluginResultFailedNoReason) : Copy.format(.pluginResultFailed, r.message)
            case "skipped":
                muted = true
                switch r.reason {
                case "nothing_yet": status = Copy.text(.planNothingYet)
                case "client_absent": status = Copy.text(.planNotOnThisMac)
                default: status = r.message.isEmpty ? Copy.text(.planBlockedFallback) : r.message
                }
            default: status = r.message.isEmpty ? Copy.text(.planBlockedFallback) : r.message
            }
            let detail = r.reason == "client_absent" || r.reason == "nothing_yet" ? [] : skipLines(r.skipped)
            return ClientLine(id: r.client, key: "\(index):\(r.client.rawValue)", title: r.client.title, status: status,
                              detail: detail, disclosures: [], muted: muted)
        }
    }

    /// An installed plugin's detail page: the clients it is installed in.
    public static func installedLines(_ clients: [InventoryClient]) -> [ClientLine] {
        clients.enumerated().map { index, c in
            let status: String
            if c.result == "partial" { status = Copy.text(.pluginResultPartial) }
            else if !c.enabled { status = Copy.text(.pluginClientOff) }
            else { status = Copy.text(.planInstalled) }
            return ClientLine(id: c.client, key: "\(index):\(c.client.rawValue)", title: c.client.title,
                              status: status, detail: skipLines(c.skipped), disclosures: [], muted: false)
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

    /// Hooks, servers and anything else the plugin would run: always said, never hidden behind a count alone.
    /// The hook number counts events, the way the runner counts hooks everywhere (the catalog's and the
    /// installed page's numbers too); every command of every event is listed under it, one line each.
    /// An event with no command text adds no line.
    private static func discloses(hooks: [HookPart], mcp: [McpPart], lsp: [McpPart] = [],
                                  also: [AlsoRuns] = []) -> [Disclosure] {
        var out: [Disclosure] = []
        if !hooks.isEmpty {
            let lines = hooks.flatMap { h in
                h.commands.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
                    .map { Copy.format(.planHookRuns, h.event, $0) }
            }
            out.append(Disclosure(headline: hooks.count == 1 ? Copy.text(.planRunsOneHook) : Copy.format(.planRunsHooks, hooks.count),
                                  lines: lines))
        }
        if !mcp.isEmpty {
            out.append(Disclosure(headline: mcp.count == 1 ? Copy.text(.planStartsOneMcp) : Copy.format(.planStartsMcp, mcp.count),
                                  lines: mcp.map { Copy.format(.planMcpCommand, $0.name, $0.command) }))
        }
        if !lsp.isEmpty {
            out.append(Disclosure(headline: lsp.count == 1 ? Copy.text(.planStartsOneLsp) : Copy.format(.planStartsLsp, lsp.count),
                                  lines: lsp.map { Copy.format(.planLspCommand, $0.name, $0.command) }))
        }
        if !also.isEmpty {
            out.append(Disclosure(headline: Copy.text(.planAlsoRuns), lines: also.map(alsoLine)))
        }
        return out
    }

    /// One line for one extra thing the plugin runs; a kind this app does not know shows its detail alone.
    static func alsoLine(_ a: AlsoRuns) -> String {
        let key: CopyKey
        switch a.kind {
        case "frontmatter_hook": key = .alsoFrontmatterHook
        case "bin": key = .alsoBin
        case "monitor": key = .alsoMonitor
        case "workflow": key = .alsoWorkflow
        case "output_style": key = .alsoOutputStyle
        case "hook_module": key = .alsoHookModule
        case "mcp_bundle": key = .alsoMcpBundle
        default: return a.detail
        }
        return Copy.format(key, a.detail)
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
        case "lsp_server": return Copy.text(.catalogCountLsp)
        default: return kind.replacingOccurrences(of: "_", with: " ")
        }
    }
}
