import Foundation
import Testing
@testable import SceneryKit

/// The catalog table's rows (the approved mock `after/free/catalog-light.png`) and the plugin page's per-client plan.
struct CatalogColumnsTests {
    private let repo = "scenery-fixtures/market-demo"

    /// The demo repository with one skill in each state, as the snapshot tool's catalog scenario builds it.
    private func demoSource() throws -> MarketSource {
        var object = try #require(try JSONSerialization.jsonObject(with: Fixtures.data("market-add.json")) as? [String: Any])
        var sources = try #require(object["sources"] as? [[String: Any]])
        var items = try #require(sources[0]["items"] as? [[String: Any]])
        let template = try #require(items.first { $0["name"] as? String == "notes" })
        func extra(_ name: String, _ description: String, state: String, reason: String? = nil) -> [String: Any] {
            var copy = template
            copy["id"] = "market:\(repo):skill:skills/\(name)"
            copy["name"] = name
            copy["install_name"] = name
            copy["path"] = "skills/\(name)"
            copy["description"] = description
            copy["state"] = state
            copy["reason"] = reason ?? NSNull()
            return copy
        }
        items.append(extra("changelog", "Writes a changelog entry from the commits since the last tag.", state: "installed"))
        items.append(extra("release-notes", "Turns merged pull requests into release notes.", state: "update_available"))
        items.append(extra("legacy-importer", "Imports old documents.", state: "not_supported", reason: "has_symlink"))
        sources[0]["items"] = items
        object["sources"] = sources
        let data = try JSONSerialization.data(withJSONObject: object)
        return try #require(RunnerJSON.decoder().decode(MarketReport.self, from: data).sources.first)
    }

    private func line(_ row: CatalogRow) -> String {
        let button = row.button.map { "\($0)" } ?? "-"
        return [row.name, row.kindText, row.check.word, row.status?.word ?? "", button].joined(separator: " | ")
    }

    @Test func marketDemoRows() throws {
        let rows = CatalogPresenter.rows(try demoSource())
        #expect(rows.map(line) == [
            "changelog | Skill | No findings | Installed | -",
            "elsewhere | Plugin | Not checked | Not supported | -",
            "fetcher | Skill | Critical |  | installAsk",
            "legacy-importer | Skill | No findings | Not supported | -",
            "notes | Skill | No findings | Name in use | -",
            "proofread | Skill | No findings |  | install",
            "release-notes | Skill | No findings | Installed | update",
            "writing | Plugin | No findings |  | install",
        ])
        // Tones: Installed is green, Not supported and Name in use are grey, the check words are the portal's.
        func status(_ name: String) -> StatusTone? { rows.first { $0.name == name }?.status?.tone }
        #expect(status("changelog") == .ok && status("elsewhere") == .idle && status("notes") == .idle)
        #expect(rows.first { $0.name == "fetcher" }?.check.tone == .bad)
        #expect(rows.first { $0.name == "elsewhere" }?.check.tone == .busy)
        // The description is one value; the table truncates it and shows all of it as the tooltip.
        #expect(rows.first { $0.name == "fetcher" }?.description == "fetcher skill.")
    }

    @Test func justInstalledShowsUndoInPlaceOfInstall() throws {
        let source = try demoSource()
        // The catalog reports it installed once the install ran; until then Undo is not offered.
        let changelog = try #require(source.items.first { $0.name == "changelog" }).id
        let proofread = try #require(source.items.first { $0.name == "proofread" }).id
        let rows = CatalogPresenter.rows(source, undoable: [changelog, proofread])
        #expect(rows.first { $0.id == proofread }?.button == .install)
        let row = try #require(rows.first { $0.id == changelog })
        #expect(row.status == StatusWord(word: "Installed", tone: .ok) && row.button == .undo)
        #expect(row.button?.title == "Undo")
        #expect(CatalogButton.install.title == "Install" && CatalogButton.installAsk.title == "Install\u{2026}")
        #expect(CatalogButton.update.title == "Update\u{2026}")
    }

    @Test func pluginPlanFoldsAbsentClients() throws {
        let plan = try #require(try Fixtures.market("market-plan.json").report.plan)
        let folded = PluginCardPresenter.foldAbsent(PluginCardPresenter.planLines(plan))
        #expect(folded.present.map(\.title) == ["Claude Code", "Codex"])
        #expect(folded.absentLine == "Not on this Mac: Cursor, Gemini CLI, Antigravity, VS Code, Windsurf, pi")
        // Nothing absent: no closing line.
        let only = PluginCardPresenter.foldAbsent(PluginCardPresenter.planLines(plan).filter { !$0.absent })
        #expect(only.absentLine == nil && only.present.count == 2)
    }

    @Test func columnsFitTheMinimumWindow() throws {
        // At the 900 pt window with the sidebar open the narrow set leaves Description its 112 pt, so the table
        // never scrolls sideways; the wide set is used only when Description would keep 200 pt.
        let content: CGFloat = 900 - 240 - 16
        let narrow = ToolColumns.catalog(minimum: true)
        let description = try #require(narrow.first { $0.id == "description" })
        #expect(content - narrow.compactMap(\.width).reduce(0, +) >= description.minWidth)
        #expect(description.minWidth == 112 && (narrow.first?.width ?? 0) >= 120)
        // Kind is one short word, so it is narrow in both sets.
        #expect(narrow.first { $0.id == "kind" }?.width == 56 && ToolColumns.catalog(minimum: false).first { $0.id == "kind" }?.width == 64)
        #expect(ToolColumns.catalog(minimum: false).map(\.id) == ["name", "kind", "description", "check", "status", "actions"])
    }
}
