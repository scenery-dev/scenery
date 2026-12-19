import Foundation
import Testing
@testable import SceneryKit

@Suite struct RowHoverTests {
    @Test func hoveredSelectableUnselectedRowShowsTint() {
        #expect(RowHover.shows(row: 2, hovered: 2, selected: [], selectable: true))
        #expect(RowHover.shows(row: 2, hovered: 2, selected: [1, 3], selectable: true))
    }

    @Test func selectedRowShowsNoTint() {
        #expect(!RowHover.shows(row: 2, hovered: 2, selected: [2], selectable: true))
    }

    @Test func otherRowsAndUnselectableRowsShowNoTint() {
        #expect(!RowHover.shows(row: 1, hovered: 2, selected: [], selectable: true))
        #expect(!RowHover.shows(row: 2, hovered: nil, selected: [], selectable: true))
        #expect(!RowHover.shows(row: 2, hovered: 2, selected: [], selectable: false))
    }

    @Test func targetIgnoresOutsideAndUnselectableRows() {
        #expect(RowHover.target(row: 1, rowCount: 3, selectable: { _ in true }) == 1)
        #expect(RowHover.target(row: -1, rowCount: 3, selectable: { _ in true }) == nil)
        #expect(RowHover.target(row: 3, rowCount: 3, selectable: { _ in true }) == nil)
        #expect(RowHover.target(row: 1, rowCount: 3, selectable: { $0 != 1 }) == nil)
    }

    @Test func tintIsWeakerThanSelectionAndSelfContained() {
        #expect(Theme.Tokens.rowHover.light.alpha <= 0.06 && Theme.Tokens.rowHover.dark.alpha <= 0.06)
    }
}
