import Foundation

/// The one small button of a catalog row. A plugin's Install opens its page (the page is the confirmation); an
/// item with a finding asks first ("Install..."); a just-installed one shows Undo in place of Install.
public enum CatalogButton: Equatable {
    case install, installAsk, update, undo

    public var title: String {
        switch self {
        case .install: return Copy.text(.catalogInstall)
        case .installAsk: return Copy.text(.catalogInstall) + "\u{2026}"
        case .update: return Copy.text(.catalogUpdateEllipsis)
        case .undo: return Copy.text(.undo)
        }
    }
}

/// What the plugin card's buttons can do, primary first: Install (not installed), Update (a newer version),
/// Finish install (an AI client on this Mac that does not have it yet). Nothing is installed without the card.
public enum PluginCardAction: Equatable { case install, update, finishInstall }

/// One row of a repository's catalog table: Name, Kind, Description, Check, Status and one small button.
public struct CatalogRow: Equatable, Identifiable {
    public let id: String
    public let name: String
    /// "Skill" or "Plugin": one short word, so the Kind column stays narrow.
    public let kindText: String
    /// "Skill in <plugin>" for a skill that lives inside a plugin (the Kind cell's tooltip); nil otherwise.
    public let kindHelp: String?
    public let isPlugin: Bool
    /// One line (the table cuts it at the end and shows all of it as the tooltip); empty when there is none.
    public let description: String
    public let check: StatusWord
    /// Installed, Not supported or Name in use; nil (an empty cell) for an item that can be installed.
    public let status: StatusWord?
    public let button: CatalogButton?
    /// Why it cannot be installed (the status cell's tooltip); nil when it can.
    public let reason: String?

    /// The words VoiceOver reads for the row: "name, kind, status, check".
    public var announcement: String {
        [name, kindHelp ?? kindText, status?.word ?? "", check.word].filter { !$0.isEmpty }.joined(separator: ", ")
    }
}

public struct LabelledCount: Equatable {
    public let label: String
    public let count: Int
}

/// Everything the catalog detail page of one item shows.
public struct CatalogDetail: Equatable {
    public let item: CatalogItem
    /// The meta row under the title: the kind, the status, the check.
    public let meta: [StatusWord]
    /// "Source" (Owner, Repository, Commit) and, for a plugin, "Contains" (the five counts, MCP servers by name).
    public let factGroups: [DetailFactGroup]
    /// Highest severity first; the same findings (and fixes) as an installed item's page.
    public let findings: [DetailFinding]
    /// Plugins: Commands, Agents, Skills, Hooks, MCP servers (all five, zeros included), then Language servers
    /// when there are any. Empty for skills.
    public let contents: [LabelledCount]
    /// A plugin's skills, each with its own button, by name.
    public let memberSkills: [CatalogRow]
    /// MCP servers a plugin lists (only listed, never installed).
    public let mcpServers: [String]
    /// The reason it cannot be installed, the name-in-use note, or the update hint; nil when none applies.
    public let note: String?
    /// A plugin's card buttons, primary first; empty for a skill and for a plugin with nothing to do.
    public let pluginActions: [PluginCardAction]
    /// A skill installed with a plugin: it is managed there, so its own page offers no Update or Uninstall.
    public let partOf: PartOfPlugin?
}

/// The plugin a skill was installed with.
public struct PartOfPlugin: Equatable {
    public let id: String
    public let name: String
}

public enum CatalogPresenter {
    /// Skills and plugins by name (the table's default sort). An item of any other kind is not listed.
    /// `undoable`: items installed on this page, which show Undo in place of Install.
    public static func rows(_ source: MarketSource, undoable: Set<String> = []) -> [CatalogRow] {
        let names = Dictionary(source.items.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
        return source.items.filter { $0.kind == "plugin" || $0.kind == "skill" }.sorted(by: byName)
            .map { row($0, pluginNames: names, undoable: undoable) }
    }

    private static func byName(_ a: CatalogItem, _ b: CatalogItem) -> Bool {
        let c = a.name.localizedCaseInsensitiveCompare(b.name)
        return c == .orderedSame ? a.id < b.id : c == .orderedAscending
    }

    /// A skill whose installed copy came with a plugin (`installed.part_of`) is "installed with the plugin"
    /// wherever it is listed: on the plugin's page and in the table, with no button of its own.
    public static func detail(_ id: String, in source: MarketSource, undoable: Set<String> = []) -> CatalogDetail? {
        guard let item = source.items.first(where: { $0.id == id }) else { return nil }
        let isPlugin = item.kind == "plugin"
        let byID = Dictionary(source.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let members = item.skills.compactMap { byID[$0] }.sorted(by: byName)
        var contents: [LabelledCount] = []
        if isPlugin, let c = item.contents {
            contents = [
                LabelledCount(label: Copy.text(.catalogCountCommands), count: c.commands),
                LabelledCount(label: Copy.text(.catalogCountAgents), count: c.agents),
                LabelledCount(label: Copy.text(.catalogCountSkills), count: c.skills),
                LabelledCount(label: Copy.text(.catalogCountHooks), count: c.hooks),
                LabelledCount(label: Copy.text(.catalogCountMcp), count: c.mcpServers),
            ]
            if c.lspServers > 0 {
                contents.append(LabelledCount(label: Copy.text(.catalogCountLsp), count: c.lspServers))
            }
        }
        let tone = RowPresenter.check(item.check).1
        let kind = Copy.text(isPlugin ? .catalogKindPlugin : .catalogKindSkill)
        var meta = [StatusWord(word: kind, tone: .none)]
        if let state = stateWord(item) { meta.append(state) }
        meta.append(CheckWord.make(CheckVerdict(tone)))
        return CatalogDetail(
            item: item, meta: meta,
            factGroups: factGroups(item, source: source, contents: contents),
            findings: DetailPresenter.detailFindings(item.check), contents: contents,
            memberSkills: members.map { row($0, pluginNames: [:], undoable: undoable) }, mcpServers: item.mcpServers,
            note: note(item),
            pluginActions: isPlugin ? pluginActions(item) : [],
            partOf: item.installed?.partOf.flatMap { pid in
                byID[pid].map { PartOfPlugin(id: pid, name: $0.name) }
            })
    }

    /// The state in words for the meta row: always one for a listed item.
    static func stateWord(_ item: CatalogItem) -> StatusWord? {
        switch item.state {
        case .installed: return StatusWord(word: Copy.text(.catalogInstalled), tone: .ok)
        case .updateAvailable: return StatusWord(word: Copy.text(.catalogStateUpdate), tone: .cue)
        case .notSupported: return StatusWord(word: Copy.text(.catalogNotSupported), tone: .idle)
        case .nameTaken: return StatusWord(word: Copy.text(.catalogNameTaken), tone: .idle)
        case .contentsOnly: return StatusWord(word: Copy.text(.catalogContentsOnly), tone: .idle)
        case .available: return StatusWord(word: Copy.text(.catalogNotInstalled), tone: .idle)
        case .unknown: return nil
        }
    }

    /// The facts column: Source (owner, repository, commit), a skill's "Installs to", and a plugin's counts.
    private static func factGroups(_ item: CatalogItem, source: MarketSource, contents: [LabelledCount]) -> [DetailFactGroup] {
        let parts = source.id.split(separator: "/", maxSplits: 1).map(String.init)
        var sourceFacts: [DetailFact] = []
        if parts.count == 2 {
            sourceFacts.append(DetailFact(label: Copy.text(.catalogOwnerLabel), value: parts[0]))
            sourceFacts.append(DetailFact(label: Copy.text(.catalogRepositoryLabel), value: parts[1]))
        } else {
            sourceFacts.append(DetailFact(label: Copy.text(.catalogRepositoryLabel), value: source.id))
        }
        sourceFacts.append(DetailFact(label: Copy.text(.catalogCommitLabel), value: String(source.commit.prefix(7)), mono: true))
        if item.kind != "plugin" {
            sourceFacts.append(DetailFact(label: Copy.text(.catalogInstallsToLabel), value: Copy.text(.catalogInstallsToSkill)))
        }
        var groups = [DetailFactGroup(title: Copy.text(.catalogSourceLabel), facts: sourceFacts)]
        if !contents.isEmpty {
            let facts = contents.map { c -> DetailFact in
                // MCP servers read "1 (lint)": the count, then the names.
                if c.label == Copy.text(.catalogCountMcp), !item.mcpServers.isEmpty {
                    return DetailFact(label: c.label, value: "\(c.count) (\(item.mcpServers.joined(separator: ", ")))")
                }
                return DetailFact(label: c.label, value: String(c.count))
            }
            groups.append(DetailFactGroup(title: Copy.text(.catalogContains), facts: facts))
        }
        return groups
    }

    /// Plain words for the runner's `reason`; a value this app does not know gets a generic line.
    public static func reasonText(_ reason: String) -> String {
        switch reason {
        case "invalid_name": return Copy.text(.catalogReasonInvalidName)
        case "has_symlink": return Copy.text(.catalogReasonSymlink)
        case "external_source": return Copy.text(.catalogReasonExternal)
        case "unsupported_source": return Copy.text(.catalogReasonUnsupported)
        case "source_missing": return Copy.text(.catalogReasonMissing)
        case "root_skill_too_large": return Copy.text(.catalogReasonRootTooLarge)
        case "root_skill_in_plugin_repo": return Copy.text(.catalogReasonRootInPlugin)
        case "plugin_install_later": return Copy.text(.catalogPluginLater)
        default: return Copy.text(.catalogReasonGeneric)
        }
    }

    /// The Status cell and the button of one item (see the table in the Mac redesign plan, Task 9).
    private static func state(_ item: CatalogItem, asks: Bool) -> (StatusWord?, CatalogButton?) {
        guard item.kind == "skill" || item.kind == "plugin" else { return (nil, nil) }
        let installed = StatusWord(word: Copy.text(.catalogInstalled), tone: .ok)
        if item.kind == "skill", item.installed?.partOf != nil { return (installed, nil) }
        switch item.state {
        case .available: return (nil, asks ? .installAsk : .install)
        case .installed: return (installed, nil)
        case .updateAvailable:
            // A plugin that is turned off cannot be updated: the runner refuses until it is enabled.
            return (installed, item.kind == "plugin" && item.installed?.state == "disabled" ? nil : .update)
        case .notSupported: return (StatusWord(word: Copy.text(.catalogNotSupported), tone: .idle), nil)
        case .nameTaken: return (StatusWord(word: Copy.text(.catalogNameTaken), tone: .idle), nil)
        case .contentsOnly:
            // A plugin Scenery cannot read (another repository, an unknown source) has a reason; the rest list contents.
            guard item.kind == "plugin" else { return (nil, nil) }
            let word = item.reason == nil ? Copy.text(.catalogContentsOnly) : Copy.text(.catalogNotSupported)
            return (StatusWord(word: word, tone: .idle), nil)
        case .unknown: return (nil, nil)
        }
    }

    private static func row(_ item: CatalogItem, pluginNames: [String: String], undoable: Set<String>) -> CatalogRow {
        let tone = RowPresenter.check(item.check).1
        let hasFinding = tone == .warning || tone == .critical
        var (status, button) = state(item, asks: hasFinding)
        if undoable.contains(item.id), item.state == .installed || item.state == .updateAvailable {
            (status, button) = (StatusWord(word: Copy.text(.catalogInstalled), tone: .ok), .undo)
        }
        let isPlugin = item.kind == "plugin"
        let inPlugin = isPlugin ? nil : item.plugins.compactMap { pluginNames[$0] }.first
        return CatalogRow(
            id: item.id, name: item.name,
            kindText: Copy.text(isPlugin ? .catalogKindPlugin : .catalogKindSkill),
            kindHelp: inPlugin.map { Copy.format(.catalogKindInPlugin, $0) },
            isPlugin: isPlugin, description: item.description ?? "",
            check: CheckWord.make(CheckVerdict(tone)), status: status, button: button,
            reason: item.state == .nameTaken ? Copy.text(.catalogNameTakenNote)
                : (item.state == .notSupported ? reasonText(item.reason ?? "") : nil))
    }

    private static func pluginActions(_ item: CatalogItem) -> [PluginCardAction] {
        var out: [PluginCardAction] = []
        // The runner refuses Update and Finish install while the plugin is turned off.
        if item.installed?.state == "disabled" { return out }
        switch item.state {
        case .available: out.append(.install)
        case .updateAvailable: out.append(.update)
        default: break
        }
        if item.state == .installed || item.state == .updateAvailable, item.installed?.missingClients.isEmpty == false {
            out.append(.finishInstall)
        }
        return out
    }

    private static func note(_ item: CatalogItem) -> String? {
        if item.state == .nameTaken { return Copy.text(.catalogNameTakenNote) }
        // A plugin's "installing a plugin comes later" line is already the page's install line.
        if let reason = item.reason, reason != "plugin_install_later" { return reasonText(reason) }
        if item.kind == "plugin", item.installed?.state == "disabled",
           item.state == .updateAvailable || item.installed?.missingClients.isEmpty == false {
            return Copy.text(.catalogEnableToUpdateNote)
        }
        if item.state == .installed { return Copy.text(.catalogUpdateHint) }
        return nil
    }
}
