import AppKit
import SwiftUI
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// The sidebar list without a window server: rows, selection and keyboard focus.
@MainActor
struct SidebarListTests {
    private final class Box { var selected: SidebarItem? = .category(.all); var chosen: [SidebarItem] = [] }

    private func rows() -> [SidebarRowData] {
        SidebarItems.items(teamsMode: false, marketplaceVisible: true,
                           repositories: []).map { item in
            SidebarRowData(item: item, title: SidebarItems.title(item), symbol: SidebarItems.symbol(item),
                           count: nil, cue: false, tooltip: nil, accessibilityLabel: SidebarItems.title(item))
        }
    }

    private func make(_ box: Box) -> (SidebarListCoordinator, SidebarNSTableView) {
        let spec = SidebarList(rows: rows(), selected: box.selected, onSelect: { box.chosen.append($0) }, menu: { _ in [] })
        let coordinator = SidebarListCoordinator(spec)
        let table = SidebarList.makeTable(coordinator: coordinator)
        table.frame = NSRect(x: 0, y: 0, width: 240, height: 500)
        coordinator.update(spec)
        return (coordinator, table)
    }

    @Test func headersAndSeparatorsCannotBeSelected() {
        let box = Box()
        let (coordinator, table) = make(box)
        let all = rows().map(\.item)
        for (index, item) in all.enumerated() {
            #expect(coordinator.tableView(table, shouldSelectRow: index) == item.isSelectable)
        }
        #expect(all.contains(.separator) && all.contains(.sectionHeader("Marketplace")))
    }

    @Test func modelSelectionShowsWithoutEcho() {
        let box = Box()
        box.selected = .category(.skills)
        let (_, table) = make(box)
        #expect(table.selectedRow == rows().firstIndex { $0.item == .category(.skills) })
        #expect(box.chosen.isEmpty)
    }

    @Test func arrowKeyLandingOnARowChoosesIt() throws {
        let box = Box()
        let (coordinator, table) = make(box)
        defer { withExtendedLifetime(coordinator) {} }  // the table holds its delegate weakly
        let plugins = try #require(rows().firstIndex { $0.item == .category(.plugins) })
        table.selectRowIndexes(IndexSet(integer: plugins), byExtendingSelection: false)
        #expect(box.chosen == [.category(.plugins)])
    }

    @Test func arrowingOntoAddRepositoryOpensNothing() throws {
        let box = Box()
        let (coordinator, table) = make(box)
        defer { withExtendedLifetime(coordinator) {} }
        let add = try #require(rows().firstIndex { $0.item == .addRepository })
        table.selectRowIndexes(IndexSet(integer: add), byExtendingSelection: false)
        #expect(box.chosen.isEmpty, "landing on the row is not a request")
        #expect(table.selectedRow == add, "the row is highlighted")
        let all = try #require(rows().firstIndex { $0.item == .category(.all) })
        table.selectRowIndexes(IndexSet(integer: all), byExtendingSelection: false)
        #expect(box.chosen == [.category(.all)], "moving on leaves it")
    }

    @Test func returnOrSpaceOnAddRepositoryOpensItAndTheHighlightGoesBack() throws {
        for code: UInt16 in [36, 76, 49] {
            let box = Box()
            let (coordinator, table) = make(box)
            let add = try #require(rows().firstIndex { $0.item == .addRepository })
            table.selectRowIndexes(IndexSet(integer: add), byExtendingSelection: false)
            let event = try #require(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: 0, context: nil, characters: " ", charactersIgnoringModifiers: " ", isARepeat: false, keyCode: code))
            table.keyDown(with: event)
            #expect(box.chosen == [.addRepository])
            #expect(table.selectedRow == rows().firstIndex { $0.item == .category(.all) })
            withExtendedLifetime(coordinator) {}
        }
    }

    @Test func clickOnAddRepositoryOpensItAndTheHighlightGoesBack() throws {
        let box = Box()
        let (coordinator, table) = make(box)
        defer { withExtendedLifetime(coordinator) {} }
        let add = try #require(rows().firstIndex { $0.item == .addRepository })
        coordinator.choose(.addRepository)  // what mouseDown calls after the click
        #expect(box.chosen == [.addRepository])
        #expect(table.selectedRow == rows().firstIndex { $0.item == .category(.all) })
        _ = add
    }

    @Test func rowsHaveOneAccessibilityLabelOnTheRowView() throws {
        let box = Box()
        let (coordinator, table) = make(box)
        defer { withExtendedLifetime(coordinator) {} }
        let index = try #require(rows().firstIndex { $0.item == .category(.skills) })
        let rowView = try #require(coordinator.tableView(table, rowViewForRow: index))
        let cell = try #require(coordinator.tableView(table, viewFor: table.tableColumns[0], row: index))
        #expect(rowView.accessibilityLabel() == "Skills")
        #expect(!cell.isAccessibilityElement())
    }

    @Test func threeDigitCountsKeepTheirRoom() {
        let cell = SidebarRowCellView(frame: NSRect(x: 0, y: 0, width: 206, height: 32))
        cell.configure(SidebarRowData(item: .category(.all), title: "A very long title that must truncate before the count",
                                      symbol: "square.grid.2x2", count: 128, cue: true, tooltip: nil, accessibilityLabel: "x"))
        cell.layoutSubtreeIfNeeded()
        let count = cell.subviews.compactMap { $0 as? NSTextField }.first { $0.stringValue == "128" }
        let title = cell.subviews.compactMap { $0 as? NSTextField }.first { $0.stringValue.hasPrefix("A very") }
        #expect(count != nil && title != nil)
        guard let count, let title else { return }
        #expect(count.frame.maxX <= cell.bounds.width)
        #expect(count.frame.width >= count.intrinsicContentSize.width)
        #expect(title.frame.maxX <= count.frame.minX, "the title truncates, the count never")
    }

    @Test func addRepositoryAsksAndTheHighlightGoesBack() throws {
        let box = Box()
        let (coordinator, table) = make(box)
        defer { withExtendedLifetime(coordinator) {} }
        let add = try #require(rows().firstIndex { $0.item == .addRepository })
        table.selectRowIndexes(IndexSet(integer: add), byExtendingSelection: false)
        coordinator.choose(.addRepository)
        #expect(box.chosen == [.addRepository])
        #expect(table.selectedRow == rows().firstIndex { $0.item == .category(.all) })
    }

    @Test func toolTableLeavesTheKeyboardWithTheSidebarOrASearchField() {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled],
                              backing: .buffered, defer: false)
        let sidebar = SidebarNSTableView()
        window.contentView = NSView(frame: window.contentRect(forFrameRect: window.frame))
        window.contentView?.addSubview(sidebar)
        #expect(window.makeFirstResponder(sidebar))
        #expect(!ToolNSTableView.mayTakeKeyboard(from: window.firstResponder))
        #expect(!ToolNSTableView.mayTakeKeyboard(from: NSOutlineView()))
        #expect(!ToolNSTableView.mayTakeKeyboard(from: NSTextView()))
        #expect(ToolNSTableView.mayTakeKeyboard(from: window))
        #expect(ToolNSTableView.mayTakeKeyboard(from: ToolNSTableView()))
    }

    @Test func aNewToolTableDoesNotStealTheSidebarsFocus() async {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled],
                              backing: .buffered, defer: false)
        let content = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        window.contentView = content
        let sidebar = SidebarNSTableView()
        content.addSubview(sidebar)
        window.makeFirstResponder(sidebar)
        content.addSubview(ToolNSTableView())  // a page change creates a tool table
        try? await Task.sleep(nanoseconds: 100_000_000)
        #expect(window.firstResponder === sidebar)
    }
}
