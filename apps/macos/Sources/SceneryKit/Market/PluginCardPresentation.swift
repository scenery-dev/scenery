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
    /// One line per command or agent translated for this client ("Command edit: ~/.cursor/commands/edit.md"),
    /// each followed by one indented line per thing it loses. Shown in normal secondary text.
    public let delivered: [DeliveredPart]
    /// Things the user should know before installing: hooks that run, MCP and language servers that start, and
    /// anything else the plugin runs.
    public let disclosures: [Disclosure]
    /// A quiet line: nothing to install yet, not on this Mac. Never an error.
    public let muted: Bool
    /// The client is not on this Mac: the page folds all of these into one closing line.
    public let absent: Bool

    public init(id: ClientID, key: String, title: String, status: String, detail: [String], delivered: [DeliveredPart] = [],
                disclosures: [Disclosure], muted: Bool, absent: Bool = false) {
        self.id = id
        self.key = key
        self.title = title
        self.status = status
        self.detail = detail
        self.delivered = delivered
        self.disclosures = disclosures
        self.muted = muted
        self.absent = absent
    }
}

/// One command or agent translated for a client: "Command edit", where it was written (shown in monospace,
/// selectable), and one line for each thing the translation loses.
public struct DeliveredPart: Equatable {
    /// The kind in words ("Command") and the part's name ("edit").
    public let kind: String
    public let name: String
    /// Where it was written, `~`-masked; nil when the runner gave none.
    public let path: String?
    /// A delivery this app does not know, as the runner wrote it; nil for a translated part.
    public let note: String?
    public let losses: [String]
    /// Set for an MCP server or hook written into a config file: the line reads "MCP server key: file".
    public let configKey: CopyKey?

    public init(kind: String, name: String, path: String?, note: String? = nil, losses: [String] = [],
                configKey: CopyKey? = nil) {
        self.kind = kind
        self.name = name
        self.path = path
        self.note = note
        self.losses = losses
        self.configKey = configKey
    }

    /// "Command edit".
    public var title: String { Copy.format(.partDeliveredTitle, kind, name) }

    /// The headline: the title, with an unknown delivery word after a colon ("Agent r: brand_new").
    public var headline: String {
        note.map { Copy.format(.partDelivered, kind, name, $0) } ?? title
    }

    /// One line for tests and accessibility: "Command edit: ~/.cursor/commands/edit.md".
    public var text: String {
        if let path {
            if let configKey { return Copy.format(configKey, name, path) }
            return Copy.format(.partDelivered, kind, name, path)
        }
        return headline
    }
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

/// One bulleted line of a client's "What changes" cell: plain words, then (when there is one) a command or a
/// path in monospace after them.
public struct ChangeLine: Equatable {
    public let text: String
    public let mono: String?

    public init(_ text: String, mono: String? = nil) {
        self.text = text
        self.mono = mono
    }
}

extension ClientLine {
    /// The "What changes" cell, in reading order: what it would run (hooks, servers), what is written and where,
    /// what each translation loses, then what was left out and why.
    public var changes: [ChangeLine] {
        var out: [ChangeLine] = []
        for d in disclosures {
            if d.lines.isEmpty {
                out.append(ChangeLine(d.headline))
            } else if d.lines.count == 1 {
                out.append(ChangeLine(d.headline + ":", mono: d.lines[0]))
            } else {
                out.append(ChangeLine(d.headline + ":"))
                out.append(contentsOf: d.lines.map { ChangeLine("", mono: $0) })
            }
        }
        for part in delivered {
            if let path = part.path {
                out.append(ChangeLine(part.headline + ":", mono: path))
            } else {
                out.append(ChangeLine(part.headline))
            }
            out.append(contentsOf: part.losses.map { ChangeLine($0) })
        }
        out.append(contentsOf: detail.map { ChangeLine($0) })
        return out
    }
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
                let hasRecord = c.installed || c.summary == .installed
                if missing.contains(c.client) && hasRecord {
                    // An older install with skills only: its skills are updated, its commands and agents come with Finish install.
                    return ClientLine(id: c.client, key: key, title: c.client.title,
                                      status: Copy.text(.planGetsNewVersion), detail: [Copy.text(.planFinishAddsParts)],
                                      disclosures: discloses, muted: false)
                }
                if missing.contains(c.client) {
                    return ClientLine(id: c.client, key: key, title: c.client.title,
                                      status: Copy.text(.planNotPartOfUpdate), detail: [], disclosures: [], muted: true)
                }
                if hasRecord {
                    return ClientLine(id: c.client, key: key, title: c.client.title,
                                      status: Copy.text(.planGetsNewVersion), detail: skipLines(c.parts),
                                      delivered: deliveredLines(c.parts), disclosures: discloses, muted: false)
                }
            }
            let (status, muted) = planStatus(c)
            // A client that gets nothing is one quiet line.
            let quiet = c.summary == .notOnThisMac || c.summary == .nothingYet
            return ClientLine(id: c.client, key: key, title: c.client.title, status: status,
                              detail: quiet ? [] : skipLines(c.parts),
                              delivered: quiet ? [] : deliveredLines(c.parts), disclosures: discloses, muted: muted,
                              absent: c.summary == .notOnThisMac)
        }
    }

    private static func disclosures(for c: ClientPlan) -> [Disclosure] {
        var out = discloses(hooks: c.runsHooks, mcp: c.startsMcp, lsp: c.startsLsp, also: c.alsoRuns)
        // Codex keeps new hooks switched off until the user reviews them in Codex itself.
        if c.client == .codex, !c.runsHooks.isEmpty {
            out.append(Disclosure(headline: Copy.text(.planCodexHookReview), lines: []))
        }
        return out
    }

    /// The page's table: the clients on this Mac, and one closing line for all those that are not
    /// ("Not on this Mac: Cursor, Gemini CLI"), in the runner's order. Nil when every client is here.
    public static func foldAbsent(_ lines: [ClientLine]) -> (present: [ClientLine], absentLine: String?) {
        let absent = lines.filter(\.absent)
        return (lines.filter { !$0.absent },
                absent.isEmpty ? nil : Copy.format(.planAbsentLine, absent.map(\.title).joined(separator: ", ")))
    }

    /// Right after an install or update: one line per client.
    /// `afterUpdate`: the results came from an Update, so a partial one reads "Updated; ...".
    public static func resultLines(_ results: [ClientResult], afterUpdate: Bool = false) -> [ClientLine] {
        results.enumerated().map { index, r in
            let status: String
            var muted = false
            switch r.result {
            case "installed": status = Copy.text(.pluginResultInstalled)
            case "up_to_date": status = Copy.text(.pluginResultUpToDate); muted = true
            case "off": status = Copy.text(.pluginResultOff)
            case "on": status = Copy.text(.pluginResultOn)
            case "removed": status = Copy.text(.pluginResultRemoved)
            case "partial": status = Copy.text(afterUpdate ? .pluginResultPartialUpdated : .pluginResultPartial)
            case "failed":
                let message = r.message.trimmingCharacters(in: .whitespacesAndNewlines)
                if message.hasSuffix("was put back as it was.") {
                    // A client put back as it was after another one failed: unchanged, not failed. The runner's words alone.
                    status = message
                    muted = true
                } else {
                    status = message.isEmpty ? Copy.text(.pluginResultFailedNoReason) : Copy.format(.pluginResultFailed, message)
                }
            case "skipped":
                muted = true
                switch r.reason {
                case "nothing_yet": status = Copy.text(.planNothingYet)
                case "client_absent": status = Copy.text(.planNotOnThisMac)
                default: status = r.message.isEmpty ? Copy.text(.planBlockedFallback) : r.message
                }
            default: status = r.message.isEmpty ? Copy.text(.planBlockedFallback) : r.message
            }
            let quiet = r.reason == "client_absent" || r.reason == "nothing_yet"
            return ClientLine(id: r.client, key: "\(index):\(r.client.rawValue)", title: r.client.title, status: status,
                              detail: (quiet ? [] : skipLines(r.skipped)),
                              delivered: quiet ? [] : deliveredLines(r.delivered), disclosures: [], muted: muted,
                              absent: r.reason == "client_absent")
        }
    }

    /// An installed plugin's detail page: the clients it is installed in.
    public static func installedLines(_ clients: [InventoryClient]) -> [ClientLine] {
        clients.enumerated().map { index, c in
            let status: String
            if !c.enabled { status = Copy.text(.pluginClientOff) }
            else if c.result == "partial" { status = Copy.text(.pluginResultPartial) }
            else { status = Copy.text(.planInstalled) }
            return ClientLine(id: c.client, key: "\(index):\(c.client.rawValue)", title: c.client.title,
                              status: status, detail: skipLines(c.skipped),
                              delivered: deliveredLines(c.delivered), disclosures: [], muted: false)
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

    /// One entry per translated command or agent: its kind and name, where it was written, and each thing the
    /// translation loses. A part with a delivery this app does not know is still listed, with the runner's
    /// word. Shared-folder skills, native parts and skipped parts give no entry here.
    public static func deliveredLines(_ parts: [PartPlan]) -> [DeliveredPart] {
        var out: [DeliveredPart] = []
        for p in parts {
            let kind = kindSingular(p.kind)
            switch p.delivery {
            case "skipped", "shared_folder", "native": continue
            case "config":
                let path = p.path?.trimmingCharacters(in: .whitespaces).nilIfEmpty
                let key: CopyKey? = p.kind == "mcp_server" ? .partConfigMcp : p.kind == "hook" ? .partConfigHook : nil
                out.append(DeliveredPart(kind: kind, name: p.key ?? p.name, path: path, note: nil,
                                         losses: p.losses.flatMap(lossTexts), configKey: key))
            case "translated":
                let path = p.path?.trimmingCharacters(in: .whitespaces).nilIfEmpty
                out.append(DeliveredPart(kind: kind, name: p.name, path: path, losses: p.losses.flatMap(lossTexts)))
            default:
                out.append(DeliveredPart(kind: kind, name: p.name, path: nil, note: p.delivery))
            }
        }
        return out
    }

    /// The words for one loss, one or more lines; a code this app does not know is shown with its detail (or
    /// the code itself). A known code that arrives without its detail reads as its own text without it.
    static func lossTexts(_ loss: Loss) -> [String] {
        let detail = loss.detail?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        /// The text with its detail, or without when there is none ("Its tool list is not kept: %@" -> "Its tool list is not kept").
        func with(_ key: CopyKey) -> [String] {
            if let d = detail { return [Copy.format(key, d)] }
            return [Copy.text(key).replacingOccurrences(of: ": %@", with: "")]
        }
        switch loss.code {
        case "slash_name": return detail.map { [Copy.format(.lossSlashName, $0)] } ?? [Copy.text(.lossSlashNameBare)]
        case "arguments":
            if detail == "positional" { return [Copy.text(.lossArgumentsPositional)] }
            if let d = detail, d.contains("not documented") { return [Copy.text(.lossArgumentsLeftAsText)] }
            return [Copy.text(.lossArguments)]
        case "claude_variables": return with(.lossClaudeVariables)
        case "plugin_root_space": return [Copy.text(.lossPluginRootSpace)]
        case "tool_limits": return [Copy.text(.lossToolLimits)]
        case "model": return [Copy.text(.lossModel)]
        case "shell_lines": return [Copy.text(.lossShellLines)]
        case "file_refs": return [Copy.text(.lossFileRefs)]
        case "other_settings": return with(.lossOtherSettings)
        case "tool_list":
            guard let d = detail else { return with(.lossToolList) }
            let pieces = d.components(separatedBy: ";").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
            let words = pieces.map { piece -> String in
                switch piece {
                case "read-only": return Copy.text(.toolListReadOnly)
                case "shell turned off": return Copy.text(.toolListNoShell)
                case "can use every tool": return Copy.text(.toolListEveryTool)
                case "a ban could not be read": return Copy.text(.toolListBanUnreadable)
                case "only its built-in tools": return Copy.text(.toolListBuiltInOnly)
                default: return piece
                }
            }
            return [Copy.format(.lossToolList, words.joined(separator: "; "))]
        case "tools_dropped":
            guard let d = detail else { return with(.lossToolsDropped) }
            var plain: [String] = []
            var extra: [String] = []
            for piece in d.components(separatedBy: ",").map({ $0.trimmingCharacters(in: .whitespaces) }) where !piece.isEmpty {
                let shared = " (same tool as a banned one)"
                if piece == "(unreadable entry)" { extra.append(Copy.text(.lossToolEntryUnreadable)) }
                else if piece.hasSuffix(shared) {
                    extra.append(Copy.format(.lossToolSharedWithBan, String(piece.dropLast(shared.count))))
                } else { plain.append(piece) }
            }
            return (plain.isEmpty ? [] : [Copy.format(.lossToolsDropped, plain.joined(separator: ", "))]) + extra
        case "tool_patterns":
            guard let d = detail else { return [Copy.text(.lossToolPatterns)] }
            let marker = "; not enforced:"
            var allow = d
            var ban: String?
            if let r = d.range(of: marker) {
                allow = String(d[..<r.lowerBound])
                ban = String(d[r.upperBound...]).trimmingCharacters(in: .whitespaces)
            } else if d.hasPrefix("not enforced:") {
                allow = ""
                ban = String(d.dropFirst("not enforced:".count)).trimmingCharacters(in: .whitespaces)
            }
            allow = allow.trimmingCharacters(in: .whitespaces)
            var out: [String] = []
            if !allow.isEmpty { out.append(Copy.format(.lossToolPatternsDetail, allow)) }
            if let ban, !ban.isEmpty { out.append(Copy.format(.lossToolBanNotEnforced, ban)) }
            return out.isEmpty ? [Copy.text(.lossToolPatterns)] : out
        case "gemini_syntax": return with(.lossGeminiSyntax)
        case "hook_matcher": return with(.lossHookMatcher)
        case "settings_loose": return [Copy.text(.lossSettingsLoose)]
        case "settings_unreadable": return [Copy.text(.lossSettingsUnreadable)]
        case "shared_skill_visible": return [Copy.text(.lossSharedSkillVisible)]
        case "shell_runs": return [Copy.text(.lossShellRuns)]
        default: return [Copy.format(.lossUnknown, detail ?? loss.code)]
        }
    }

    private static func kindSingular(_ kind: String) -> String {
        switch kind {
        case "command": return Copy.text(.partKindCommand)
        case "agent": return Copy.text(.partKindAgent)
        case "skill": return Copy.text(.partKindSkill)
        case "hook": return Copy.text(.partKindHook)
        case "mcp_server": return Copy.text(.partKindMcpServer)
        case "lsp_server": return Copy.text(.partKindLsp)
        default: return Copy.text(.partKindOther)
        }
    }

    /// One muted line per kind and reason for the parts left out; `client_absent` and `blocked` say nothing
    /// here (the status line does). A client that reads the shared skills folder unconfirmed says so once.
    private static func skipLines(_ parts: [PartPlan]) -> [String] {
        var lines: [String] = []
        var seen = Set<String>()
        for p in parts where p.isSkipped {
            guard let reason = p.reason, reason != "client_absent", reason != "blocked" else { continue }
            var line: String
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
            case "name_taken" where p.kind == "mcp_server" || p.key != nil:
                // With a note from the runner (another Scenery plugin holds the name, or a sibling server
                // has the same name) "you already have one" would be wrong: the note says why instead.
                let hasNote = p.note?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty != nil
                    && p.note != "unconfirmed"
                line = Copy.format(hasNote ? .partSkippedOther : .partConfigNameTaken, p.key ?? p.name)
                key = reason + "|" + p.kind + "|" + (p.key ?? p.name)
            case "no_hook_file":
                // The runner's note repeats this; one line says it for every event.
                line = Copy.text(.partNoHookFile)
                key = reason
                if seen.insert(key).inserted { lines.append(line) }
                continue
            case "not_for_this_client" where p.kind == "hook":
                line = Copy.format(.partNotForThisClient, kindTitle(p.kind))
                key = reason + "|" + p.kind
            case "config_unusable", "client_settings", "variables", "not_for_this_client", "relative_path":
                let named = kindSingular(p.kind) + " " + (p.key ?? p.name)
                switch reason {
                case "config_unusable":
                    if let file = p.path?.trimmingCharacters(in: .whitespaces).nilIfEmpty {
                        line = Copy.format(.partConfigUnusable, named, file)
                    } else { line = Copy.format(.partSkippedOther, named) }
                case "client_settings": line = Copy.format(.partClientSettings, named)
                case "variables": line = Copy.format(.partVariables, named)
                case "relative_path": line = Copy.format(.partRelativePath, named)
                default: line = Copy.format(.partNotForThisClient, named)
                }
                key = reason + "|" + p.kind + "|" + (p.key ?? p.name)
            case "name_taken", "invalid_name", "no_mapped_tools", "unreadable", "gemini_syntax":
                let named = kindSingular(p.kind) + " " + p.name
                let k: CopyKey = reason == "name_taken" ? .partNameTaken : reason == "invalid_name" ? .partInvalidName
                    : reason == "no_mapped_tools" ? .partNoMappedTools : reason == "unreadable" ? .partUnreadable
                    : .partGeminiSyntax
                line = Copy.format(k, named)
                key = reason + "|" + p.kind + "|" + p.name
            default:
                line = Copy.format(.partSkippedOther, kindTitle(p.kind))
                key = reason + "|" + p.kind
            }
            var unique = key
            // What the runner says about this part (for example which file has the same name) follows the line.
            if let note = p.note?.trimmingCharacters(in: .whitespacesAndNewlines), !note.isEmpty, note != "unconfirmed" {
                line = Copy.format(.partWithNote, line, note)
                unique += "|" + note
            }
            if seen.insert(unique).inserted { lines.append(line) }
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
        default: return Copy.text(.pluginPartKindOther)
        }
    }
}

private extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}
