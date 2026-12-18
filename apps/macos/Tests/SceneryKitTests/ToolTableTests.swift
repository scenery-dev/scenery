import AppKit
import SwiftUI
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// The tool table without a window: the model's selection shows in it, its own changes reach the model once, and
/// Select All takes only rows that can be selected.
@MainActor
struct ToolTableTests {
    private final class Box { var selection: Set<String> = []; var writes = 0; var sort: TableSort = ("name", true) }

    private func row(_ id: String, selectable: Bool = true) -> ToolTableRow {
        ToolTableRow(id: id, cells: ["name": .name(id, symbol: "sparkles")], accessibilityLabel: id, moreLabel: "more",
                 selectable: selectable, name: id)
    }

    private func make(_ rows: [ToolTableRow], _ box: Box)
        -> (ToolTable, ToolTableCoordinator, ToolNSTableView) {
        let selection = Binding<Set<String>>(get: { box.selection }, set: { box.selection = $0; box.writes += 1 })
        let sort = Binding<TableSort>(get: { box.sort }, set: { box.sort = $0 })
        let spec = ToolTable(columns: ToolColumns.allTools(teamsMode: false, minimum: false, anyRemovedRow: false),
                             rows: rows, selection: selection, sort: sort, onOpen: { _ in }, onDelete: {},
                             menu: { _ in [] }, onPerform: { _, _ in })
        let coordinator = ToolTableCoordinator(spec)
        let table = ToolTable.makeTable(coordinator: coordinator)
        table.frame = NSRect(x: 0, y: 0, width: 900, height: 400)
        coordinator.update(spec)
        return (spec, coordinator, table)
    }

    @Test func model_selection_shows_and_a_table_change_reaches_the_model_once() {
        let box = Box()
        box.selection = ["b"]
        let (spec, coordinator, table) = make([row("a"), row("b"), row("c")], box)
        #expect(table.selectedRowIndexes == IndexSet(integer: 1))
        #expect(box.writes == 0, "showing the model's selection is not echoed back")
        table.selectRowIndexes(IndexSet([0, 2]), byExtendingSelection: false)
        #expect(box.selection == ["a", "c"] && box.writes == 1)
        coordinator.update(spec)  // the view update that follows
        #expect(box.writes == 1, "no loop")
    }

    @Test func selection_survives_a_reload_by_id() {
        let box = Box()
        let (spec, coordinator, table) = make([row("a"), row("b"), row("c")], box)
        table.selectRowIndexes(IndexSet(integer: 2), byExtendingSelection: false)
        var next = spec
        next = ToolTable(columns: spec.columns, rows: [row("c"), row("a"), row("z")], selection: spec.$selection,
                         sort: spec.$sort, onOpen: { _ in }, onDelete: {}, menu: { _ in [] }, onPerform: { _, _ in })
        coordinator.update(next)
        #expect(table.selectedRowIndexes == IndexSet(integer: 0))
        #expect(box.selection == ["c"])
    }

    @Test func select_all_takes_only_selectable_rows() {
        let box = Box()
        let (_, coordinator, table) = make([row("a"), row("gone", selectable: false), row("c")], box)
        table.selectAll(table)
        withExtendedLifetime(coordinator) {}
        #expect(box.selection == ["a", "c"])
        #expect(table.selectedRowIndexes == IndexSet([0, 2]))
    }
}
