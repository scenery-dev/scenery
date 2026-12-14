import Foundation

/// What the state cell of a catalog row shows. A plugin's Install opens its card (the card is the confirmation).
public enum CatalogButton: Equatable { case install, installed, update, notSupported, nameTaken, withPlugin, none }

/// What the plugin card's buttons can do, primary first: Install (not installed), Update (a newer version),
/// Finish install (an AI client on this Mac that does not have it yet). Nothing is installed without the card.
public enum PluginCardAction: Equatable { case install, update, finishInstall }

/// One row of a repository's catalog table.
public struct CatalogRow: Equatable, Identifiable {
    public let id: String
    public let name: String
    public let kindLabel: String
    public let description: String?
    /// The name of the plugin a skill lives in (the first, when several), for the muted "in <plugin>" label.
    public let inPlugin: String?
    /// A muted reason (tooltip) for a row that cannot be installed.
    public let reason: String?
    public let button: CatalogButton
    /// The basic check found something: the table shows a warning icon.
    public let failing: Bool
    public let worst: Severity?
    /// A skill that offers Install or Update, so it can be ticked.
    public let selectable: Bool

    /// The row's mark, the same marks as the tools list: a critical finding is the cross in a circle, any
    /// other finding the triangle, nothing found no mark.
    public var mark: RowMark {
        guard failing else { return .none }
        return worst == .critical ? .critical : .warning
    }

    /// The mark's tooltip and VoiceOver words.
    public var markHelp: String {
        switch mark {
        case .critical: return Copy.text(.catalogFindingCritical)
        case .warning: return Copy.text(.catalogFindingWarning)
        default: return ""
        }
    }
}

public struct LabelledCount: Equatable {
    public let label: String
    public let count: Int
}

/// Everything the catalog detail page of one item shows.
public struct CatalogDetail: Equatable {
    public let item: CatalogItem
    /// "owner/repo at 0123456".
    public let repoLine: String
    public let installsTo: String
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
    /// Plugins first, then skills, each by name. An item of any other kind is not listed.
    public static func rows(_ source: MarketSource) -> [CatalogRow] {
        func ordered(_ kind: String) -> [CatalogItem] {
            source.items.filter { $0.kind == kind }.sorted {
                let c = $0.name.localizedCaseInsensitiveCompare($1.name)
                return c == .orderedSame ? $0.id < $1.id : c == .orderedAscending
            }
        }
        let names = Dictionary(source.items.map { ($0.id, $0.name) }, uniquingKeysWith: { a, _ in a })
        return (ordered("plugin") + ordered("skill")).map { row($0, pluginNames: names) }
    }

    /// A skill whose installed copy came with a plugin (`installed.part_of`) is "installed with the plugin"
    /// wherever it is listed: on the plugin's page and in the table, with no button of its own.
    public static func detail(_ id: String, in source: MarketSource) -> CatalogDetail? {
        guard let item = source.items.first(where: { $0.id == id }) else { return nil }
        let isPlugin = item.kind == "plugin"
        let byID = Dictionary(source.items.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let members = item.skills.compactMap { byID[$0] }.sorted {
            let c = $0.name.localizedCaseInsensitiveCompare($1.name)
            return c == .orderedSame ? $0.id < $1.id : c == .orderedAscending
        }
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
        return CatalogDetail(
            item: item, repoLine: Copy.format(.catalogRepoLine, source.id, String(source.commit.prefix(7))),
            installsTo: Copy.text(isPlugin ? .catalogInstallsToPlugin : .catalogInstallsToSkill),
            findings: DetailPresenter.detailFindings(item.check), contents: contents,
            memberSkills: members.map { row($0, pluginNames: [:]) }, mcpServers: item.mcpServers, note: note(item),
            pluginActions: isPlugin ? pluginActions(item) : [],
            partOf: item.installed?.partOf.flatMap { pid in
                byID[pid].map { PartOfPlugin(id: pid, name: $0.name) }
            })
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

    static func button(_ item: CatalogItem) -> CatalogButton {
        guard item.kind == "skill" || item.kind == "plugin" else { return .none }
        if item.kind == "skill", item.installed?.partOf != nil { return .withPlugin }
        switch item.state {
        case .available: return .install
        case .installed: return .installed
        case .updateAvailable:
            // A plugin that is turned off cannot be updated: the runner refuses until it is enabled.
            return item.kind == "plugin" && item.installed?.state == "disabled" ? .installed : .update
        case .notSupported: return .notSupported
        case .nameTaken: return .nameTaken
        case .contentsOnly, .unknown: return .none
        }
    }

    private static func row(_ item: CatalogItem, pluginNames: [String: String]) -> CatalogRow {
        let (_, tone) = RowPresenter.check(item.check)
        let failing = tone == .warning || tone == .critical
        let b = button(item)
        return CatalogRow(
            id: item.id, name: item.name,
            kindLabel: Copy.text(item.kind == "plugin" ? .catalogKindPlugin : .catalogKindSkill),
            description: item.description, inPlugin: item.plugins.compactMap { pluginNames[$0] }.first,
            reason: item.state == .nameTaken ? Copy.text(.catalogNameTakenNote)
                : (item.state == .notSupported ? reasonText(item.reason ?? "") : nil),
            button: b, failing: failing,
            worst: failing ? worst(item.check) : nil,
            // A plugin is never ticked for a bulk install: its card asks first.
            selectable: item.kind == "skill" && (b == .install || b == .update))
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

    private static func worst(_ check: CheckResult) -> Severity? {
        func rank(_ s: Severity) -> Int { s == .critical ? 2 : (s == .high ? 1 : 0) }
        let all = check.findings.map(\.severity) + (check.worst.map { [$0] } ?? [])
        return all.max { rank($0) < rank($1) }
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
