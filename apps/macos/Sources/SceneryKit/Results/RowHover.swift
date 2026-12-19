import Foundation

/// The decision behind a table row's faint mouse-over tint. Pure, so the AppKit side stays thin.
public enum RowHover {
    /// A row shows the tint only when it is the hovered one, can be selected, and is not already selected
    /// (a selected row keeps its plain selection look).
    public static func shows(row: Int, hovered: Int?, selected: IndexSet, selectable: Bool) -> Bool {
        guard let hovered, hovered == row, selectable else { return false }
        return !selected.contains(row)
    }

    /// The hovered row for a pointer over `row` (nil when outside every row): rows that cannot be selected get none.
    public static func target(row: Int, rowCount: Int, selectable: (Int) -> Bool) -> Int? {
        guard row >= 0, row < rowCount, selectable(row) else { return nil }
        return row
    }
}
