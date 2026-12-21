import AppKit
import SceneryKit
import SwiftUI

/// One cell of a tool table.
enum TableCellValue: Equatable {
    case name(String, symbol: String)
    case text(String, secondary: Bool, truncation: NSLineBreakMode)
    case status(StatusWord)
    case empty

    var sortText: String {
        switch self {
        case .name(let text, _), .text(let text, _, _): return text
        case .status(let status): return status.word
        case .empty: return ""
        }
    }

    /// The value as the cell draws it: hidden characters in a runner-provided name, path or word shown as codes
    /// (`VisibleText.escaped`). Sorting and type-select keep the raw value.
    var shown: TableCellValue {
        switch self {
        case .name(let text, let symbol): return .name(VisibleText.escaped(text), symbol: symbol)
        case .text(let text, let secondary, let truncation):
            return .text(VisibleText.escaped(text), secondary: secondary, truncation: truncation)
        case .status(let status): return .status(StatusWord(word: VisibleText.escaped(status.word), tone: status.tone))
        case .empty: return .empty
        }
    }
}

/// The one small visible button of a row (Undo, a fix, Add back, Install).
struct RowButton: Equatable {
    let title: String
    let accessibilityLabel: String
    let action: RowMenuAction
    var enabled = true
}

/// A row of the table: an id plus its cell values by column id.
struct ToolTableRow: Equatable, Identifiable {
    let id: String
    var cells: [String: TableCellValue]
    /// "name, kind, status, check", read by VoiceOver for the row.
    var accessibilityLabel: String
    /// More-actions label for the "..." button.
    var moreLabel: String
    var dimmed = false
    var selectable = true
    var button: RowButton?
    /// False for a row with nothing to offer in a menu: no "..." button.
    var hasMenu = true
    /// Hover text of a text or status cell, by column id (the Archive's Removed column: the removal time in full).
    var cellHelp: [String: String] = [:]
    /// Tool name, used by type-to-select.
    var name: String

    func sortText(_ column: String) -> String { cells[column]?.sortText ?? "" }
}

typealias TableSort = (column: String, ascending: Bool)

/// An `NSTableView` in an `NSScrollView` for SwiftUI: sortable headers, multi-select, arrow keys, type-select,
/// Return and Delete, and a menu for right-click. Click or Return opens the first selected row; Delete removes.
struct ToolTable: NSViewRepresentable {
    let columns: [ColumnSpec]
    let rows: [ToolTableRow]
    @Binding var selection: Set<String>
    @Binding var sort: TableSort
    /// Click or Return: the selected rows' ids in list order (the first one opens).
    let onOpen: ([String]) -> Void
    let onDelete: () -> Void
    let menu: ([String]) -> [RowMenuEntry]
    let onPerform: (RowMenuAction, [String]) -> Void
    /// Return only (a click opens through `onOpen`): defaults to `onOpen`. The Archive runs its row's button.
    var onReturn: (([String]) -> Void)?
    /// Tooltips of column headers, by column id.
    var headerHelp: [String: String] = [:]
    /// VoiceOver's name for the table: the page's title.
    var accessibilityTitle = ""

    func makeCoordinator() -> ToolTableCoordinator { ToolTableCoordinator(self) }

    func makeNSView(context: Context) -> NSScrollView {
        let table = Self.makeTable(coordinator: context.coordinator)
        table.setAccessibilityLabel(accessibilityTitle)
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
        #if DEBUG
        if SnapshotRenderer.isDrawing { Self.removeScrollPocket(from: scroll) }
        #endif
        context.coordinator.update(self)
        return scroll
    }

    #if DEBUG
    /// Snapshot tool only. On macOS 26 a scroll view with a vertical scroller and a header gets a "scroll pocket"
    /// (a glass blur over the header), and with SwiftUI content such as a notice in the same hosting view the
    /// off-screen `cacheDisplay` the snapshot tool uses then draws only the header (the running app composites it
    /// correctly). So the pocket is removed while snapshots are drawn and never in a normal launch. The property is
    /// not in the SDK headers, hence KVC behind `responds(to:)`; release builds do not contain this at all.
    static func removeScrollPocket(from scroll: NSScrollView) {
        let setter = NSSelectorFromString("setAllowedPocketEdges:")
        if scroll.responds(to: setter) { scroll.setValue(0, forKey: "allowedPocketEdges") }
    }
    #endif

    /// The configured table (also what the tests drive without a window).
    static func makeTable(coordinator: ToolTableCoordinator) -> ToolNSTableView {
        let table = ToolNSTableView()
        table.coordinator = coordinator
        coordinator.table = table
        table.dataSource = coordinator
        table.delegate = coordinator
        table.style = .fullWidth
        table.rowHeight = Theme.Metric.rowHeight
        table.intercellSpacing = .zero
        table.gridStyleMask = []
        table.usesAlternatingRowBackgroundColors = false
        table.backgroundColor = .clear
        table.allowsMultipleSelection = true
        table.allowsEmptySelection = true
        table.allowsColumnReordering = false
        table.allowsColumnResizing = false
        table.allowsTypeSelect = true
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.selectionHighlightStyle = .regular
        table.focusRingType = .none
        table.headerView = ToolHeaderView(frame: NSRect(x: 0, y: 0, width: 100, height: Theme.Metric.headerHeight))
        return table
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.update(self)
    }
}

final class ToolTableCoordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    var parent: ToolTable
    weak var table: ToolNSTableView?
    private var rows: [ToolTableRow] = []
    private var columns: [ColumnSpec] = []
    /// Set while the coordinator itself changes the table, so the changes are not echoed to the binding.
    private var syncing = false

    init(_ parent: ToolTable) { self.parent = parent }

    // MARK: Updating

    func update(_ new: ToolTable) {
        parent = new
        guard let table else { return }
        syncing = true
        defer { syncing = false }
        if new.columns != columns {
            columns = new.columns
            rebuildColumns(in: table)
        }
        if new.rows != rows {
            rows = new.rows
            table.clearHover()
            table.reloadData()
        }
        applySort(in: table)
        let wanted = IndexSet(rows.indices.filter { parent.selection.contains(rows[$0].id) && rows[$0].selectable })
        if table.selectedRowIndexes != wanted { table.selectRowIndexes(wanted, byExtendingSelection: false) }
        refreshJoins()
    }

    private func rebuildColumns(in table: NSTableView) {
        for column in table.tableColumns { table.removeTableColumn(column) }
        for (index, spec) in columns.enumerated() {
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(spec.id))
            let header = ToolHeaderCell(textCell: spec.title)
            header.leadingPad = index == 0 ? 18 : 8
            header.isFirst = index == 0
            column.headerCell = header
            column.headerToolTip = parent.headerHelp[spec.id]
            if let width = spec.width {
                column.minWidth = width
                column.maxWidth = width
                column.width = width
                column.resizingMask = []
            } else {
                column.minWidth = spec.minWidth
                column.maxWidth = 10_000
                column.width = 300
                column.resizingMask = .autoresizingMask
            }
            if spec.sortable {
                column.sortDescriptorPrototype = NSSortDescriptor(key: spec.id, ascending: true)
            }
            table.addTableColumn(column)
        }
        table.sizeToFit()
    }

    private func applySort(in table: NSTableView) {
        let descriptor = NSSortDescriptor(key: parent.sort.column, ascending: parent.sort.ascending)
        if table.sortDescriptors.first?.key != descriptor.key
            || table.sortDescriptors.first?.ascending != descriptor.ascending {
            table.sortDescriptors = [descriptor]
        }
        for column in table.tableColumns {
            let sorted = column.identifier.rawValue == parent.sort.column && columns.first { $0.id == parent.sort.column }?.sortable == true
            (column.headerCell as? ToolHeaderCell)?.sorted = sorted ? parent.sort.ascending : nil
        }
        table.headerView?.needsDisplay = true
    }

    /// Row views join the neighbour above or below when that one is selected too.
    func refreshJoins() {
        guard let table else { return }
        let selected = table.selectedRowIndexes
        for row in 0..<table.numberOfRows {
            if let view = table.rowView(atRow: row, makeIfNecessary: false) as? TableRowView {
                view.joinsAbove = selected.contains(row) && selected.contains(row - 1)
                view.joinsBelow = selected.contains(row) && selected.contains(row + 1)
            }
        }
    }

    // MARK: Data source and delegate

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let view = TableRowView()
        let selected = tableView.selectedRowIndexes
        if let table = tableView as? ToolNSTableView { view.showsHover = table.wantsHover(row: row) }
        view.joinsAbove = selected.contains(row) && selected.contains(row - 1)
        view.joinsBelow = selected.contains(row) && selected.contains(row + 1)
        if rows.indices.contains(row) { view.setAccessibilityLabel(rows[row].accessibilityLabel) }
        return view
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard let id = tableColumn?.identifier.rawValue, rows.indices.contains(row) else { return nil }
        let data = rows[row]
        if id == "actions" {
            let cell = reuse(tableView, "actions") { ActionsCellView() }
            cell.configure(button: data.button, moreLabel: data.moreLabel, hasMenu: data.hasMenu,
                           onButton: { [weak self] in
                               if let action = data.button?.action { self?.parent.onPerform(action, [data.id]) }
                           },
                           onMore: { [weak self] anchor in self?.showMenu(ids: [data.id], from: anchor) })
            return cell
        }
        let help = data.cellHelp[id].map(VisibleText.escaped)
        switch (data.cells[id] ?? .empty).shown {
        case .name(let text, let symbol):
            let cell = reuse(tableView, "name") { NameCellView() }
            cell.configure(text, symbol: symbol, dimmed: data.dimmed)
            return cell
        case .text(let text, let secondary, let truncation):
            let cell = reuse(tableView, "text") { TextCellView() }
            cell.configure(text, color: data.dimmed ? TableTone.tertiary : (secondary ? TableTone.secondary : TableTone.text),
                           truncation: truncation, help: help)
            return cell
        case .status(let status):
            let cell = reuse(tableView, "status") { StatusCellView() }
            cell.configure(status, dimmed: data.dimmed, help: help)
            return cell
        case .empty:
            let cell = reuse(tableView, "text") { TextCellView() }
            cell.configure("", color: TableTone.secondary, truncation: .byTruncatingTail)
            return cell
        }
    }

    private func reuse<T: NSView>(_ table: NSTableView, _ name: String, make: () -> T) -> T {
        let identifier = NSUserInterfaceItemIdentifier("tool-cell-" + name)
        if let cell = table.makeView(withIdentifier: identifier, owner: nil) as? T { return cell }
        let cell = make()
        cell.identifier = identifier
        return cell
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        rows.indices.contains(row) && rows[row].selectable
    }

    func tableView(_ tableView: NSTableView, typeSelectStringFor tableColumn: NSTableColumn?, row: Int) -> String? {
        rows.indices.contains(row) ? rows[row].name : nil
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        refreshJoins()
        table?.refreshHover()
        guard !syncing, let table else { return }
        let ids = Set(table.selectedRowIndexes.compactMap { rows.indices.contains($0) ? rows[$0].id : nil })
        if ids != parent.selection { parent.selection = ids }
    }

    func tableView(_ tableView: NSTableView, sortDescriptorsDidChange oldDescriptors: [NSSortDescriptor]) {
        guard !syncing, let first = tableView.sortDescriptors.first, let key = first.key else { return }
        if key != parent.sort.column || first.ascending != parent.sort.ascending {
            parent.sort = (key, first.ascending)
        }
    }

    // MARK: Actions from the table

    var selectedIDs: [String] {
        guard let table else { return [] }
        return table.selectedRowIndexes.compactMap { rows.indices.contains($0) ? rows[$0].id : nil }
    }

    func open() {
        let ids = selectedIDs
        if !ids.isEmpty { parent.onOpen(ids) }
    }

    /// Return or Enter: the selected rows' ids go to `onReturn`, else to `onOpen`.
    func returnPressed() {
        let ids = selectedIDs
        guard !ids.isEmpty else { return }
        (parent.onReturn ?? parent.onOpen)(ids)
    }

    func delete() { parent.onDelete() }

    /// The ids a right-click on `row` is about: the whole selection when the row is in it, else the row.
    func menuIDs(forClickedRow row: Int) -> [String] {
        guard rows.indices.contains(row) else { return [] }
        if table?.selectedRowIndexes.contains(row) == true { return selectedIDs }
        return [rows[row].id]
    }

    func isSelectable(_ row: Int) -> Bool { rows.indices.contains(row) && rows[row].selectable }

    func makeMenu(ids: [String]) -> NSMenu? {
        let entries = parent.menu(ids)
        guard !entries.isEmpty else { return nil }
        let menu = NSMenu()
        menu.autoenablesItems = false
        for entry in entries {
            if entry.action == .separator {
                menu.addItem(.separator())
                continue
            }
            let item = NSMenuItem(title: entry.title, action: #selector(pick(_:)), keyEquivalent: "")
            item.target = self
            item.isEnabled = entry.enabled
            item.toolTip = entry.disabledReason
            if entry.action == .row(.openInPortal) { item.image = ExternalLinkArrow.image }
            item.representedObject = MenuPick(action: entry.action, ids: ids)
            if entry.destructive {
                item.attributedTitle = NSAttributedString(
                    string: entry.title,
                    attributes: [.foregroundColor: entry.enabled ? Theme.Tokens.danger.nsColor : NSColor.disabledControlTextColor])
            }
            menu.addItem(item)
        }
        return menu
    }

    private func showMenu(ids: [String], from anchor: NSView) {
        guard let menu = makeMenu(ids: ids) else { return }
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: anchor.isFlipped ? anchor.bounds.height + 4 : -4), in: anchor)
    }

    final class MenuPick: NSObject {
        let action: RowMenuAction
        let ids: [String]
        init(action: RowMenuAction, ids: [String]) {
            self.action = action
            self.ids = ids
        }
    }

    @objc private func pick(_ sender: NSMenuItem) {
        guard let pick = sender.representedObject as? MenuPick else { return }
        parent.onPerform(pick.action, pick.ids)
    }
}

/// The table: Return and Delete, click-to-open, and the right-click menu.
final class ToolNSTableView: NSTableView {
    weak var coordinator: ToolTableCoordinator?

    override var acceptsFirstResponder: Bool { true }

    // MARK: Mouse-over tint

    /// The row under the pointer, if it can be selected. Pointer-only state: selection and keyboard never read it.
    private(set) var hoveredRow: Int?
    private var scrollObserver: NSObjectProtocol?
    private var resignObserver: NSObjectProtocol?

    func wantsHover(row: Int) -> Bool {
        RowHover.shows(row: row, hovered: hoveredRow, selected: selectedRowIndexes,
                       selectable: coordinator?.isSelectable(row) == true)
    }

    private func applyHover(to row: Int?) {
        guard let row, row >= 0, row < numberOfRows,
              let view = rowView(atRow: row, makeIfNecessary: false) as? TableRowView else { return }
        view.showsHover = wantsHover(row: row)
    }

    private func setHovered(_ new: Int?) {
        guard new != hoveredRow else { return }
        let old = hoveredRow
        hoveredRow = new
        applyHover(to: old)
        applyHover(to: new)
    }

    /// Forgets the hover (data reload, pointer left, window stopped being key).
    func clearHover() { setHovered(nil) }

    /// Re-applies the tint to the hovered row (the selection changed under it).
    func refreshHover() { applyHover(to: hoveredRow) }

    /// Resolves the row under the pointer now (after a scroll, or on a move).
    private func updateHoverFromPointer() {
        guard let window, window.isKeyWindow else { return clearHover() }
        let point = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        guard visibleRect.contains(point) else { return clearHover() }
        setHovered(RowHover.target(row: row(at: point), rowCount: numberOfRows) { coordinator?.isSelectable($0) == true })
    }

    override func mouseMoved(with event: NSEvent) { updateHoverFromPointer() }
    override func mouseEntered(with event: NSEvent) { updateHoverFromPointer() }
    override func mouseExited(with event: NSEvent) { clearHover() }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        takeKeyboardWhenAppearing()
        if let scrollObserver { NotificationCenter.default.removeObserver(scrollObserver) }
        if let resignObserver { NotificationCenter.default.removeObserver(resignObserver) }
        scrollObserver = nil
        resignObserver = nil
        clearHover()
        guard let window else { return }
        if trackingAreas.isEmpty {
            addTrackingArea(NSTrackingArea(rect: .zero,
                                           options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
                                           owner: self, userInfo: nil))
        }
        if let clip = enclosingScrollView?.contentView {
            clip.postsBoundsChangedNotifications = true
            scrollObserver = NotificationCenter.default.addObserver(
                forName: NSView.boundsDidChangeNotification, object: clip, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { if self?.hoveredRow != nil { self?.updateHoverFromPointer() } }
                }
        }
        resignObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didResignKeyNotification, object: window, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.clearHover() }
            }
    }

    deinit {
        if let scrollObserver { NotificationCenter.default.removeObserver(scrollObserver) }
        if let resignObserver { NotificationCenter.default.removeObserver(resignObserver) }
    }

    /// The table takes the keyboard when it appears (after Back too), so Select All and Delete reach it, unless
    /// a text field (the toolbar search) or another list (the sidebar, whose arrow keys must keep working) has it.
    private func takeKeyboardWhenAppearing() {
        DispatchQueue.main.async { [weak self] in
            guard let self, let window = self.window, Self.mayTakeKeyboard(from: window.firstResponder) else { return }
            window.makeFirstResponder(self)
        }
    }

    /// Who has the keyboard, in the terms `KeyboardRouting` decides on. A tool table that is being replaced (the
    /// page changed under it) may hand the keyboard to its successor.
    static func holder(of responder: NSResponder?) -> FocusHolder {
        switch responder {
        case is ToolNSTableView: return .toolTable
        case let sidebar as SidebarNSTableView: return .sidebar(clicked: sidebar.handsKeyboardToPage)
        case is NSText: return .textInput
        case is NSTableView: return .otherList
        default: return .window
        }
    }

    static func mayTakeKeyboard(from responder: NSResponder?) -> Bool {
        KeyboardRouting.tableMayTakeKeyboard(from: holder(of: responder))
    }

    /// Select All takes the rows that can be selected (the system one gives up when the delegate refuses any row).
    override func selectAll(_ sender: Any?) {
        let all = IndexSet((0..<numberOfRows).filter { coordinator?.isSelectable($0) == true })
        selectRowIndexes(all, byExtendingSelection: false)
    }

    override func keyDown(with event: NSEvent) {
        let plain = event.modifierFlags.intersection([.command, .shift, .control, .option]).isEmpty
        switch event.keyCode {
        case 36 where plain, 76 where plain:  // Return, Enter
            coordinator?.returnPressed()
        case 51, 117:  // Delete, forward delete (also with Command)
            coordinator?.delete()
        default:
            super.keyDown(with: event)
        }
    }

    /// A plain click selects the row and opens its page; Command and Shift click only change the selection.
    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        let row = self.row(at: point)
        super.mouseDown(with: event)
        let plain = event.modifierFlags.intersection([.command, .shift, .control, .option]).isEmpty
        if plain, event.clickCount == 1, row >= 0, selectedRowIndexes == IndexSet(integer: row) {
            coordinator?.open()
        }
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        let row = self.row(at: convert(event.locationInWindow, from: nil))
        guard row >= 0, let coordinator else { return nil }
        // A row that cannot be selected (a removed one) shows its own menu and leaves the selection alone.
        if !selectedRowIndexes.contains(row), coordinator.isSelectable(row) {
            selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        }
        return coordinator.makeMenu(ids: coordinator.menuIDs(forClickedRow: row))
    }
}

// MARK: Header

/// The header: no system chrome, a hairline under it, titles at 11 pt medium, 1 pt separators between columns.
final class ToolHeaderView: NSTableHeaderView {
    override func draw(_ dirtyRect: NSRect) {
        guard let table = tableView else { return }
        for (index, column) in table.tableColumns.enumerated() {
            column.headerCell.draw(withFrame: headerRect(ofColumn: index), in: self)
        }
        Theme.Tokens.hairline.nsColor.setFill()
        NSRect(x: 0, y: bounds.maxY - Theme.Metric.hairline, width: bounds.width, height: Theme.Metric.hairline).fill()
    }
}

final class ToolHeaderCell: NSTableHeaderCell {
    var leadingPad: CGFloat = 8
    var isFirst = false
    /// nil: not sorted by this column; true ascending.
    var sorted: Bool?

    override func draw(withFrame cellFrame: NSRect, in controlView: NSView) {
        if !isFirst {
            Theme.Tokens.hairline.nsColor.setFill()
            NSRect(x: cellFrame.minX, y: cellFrame.minY + 7, width: 1, height: cellFrame.height - 14).fill()
        }
        let color = sorted != nil ? Theme.Tokens.text.nsColor : Theme.Tokens.textSecondary.nsColor
        let text = NSAttributedString(string: stringValue, attributes: [
            .font: Theme.Font.NS.captionMedium, .foregroundColor: color,
        ])
        let size = text.size()
        let y = cellFrame.minY + (cellFrame.height - size.height) / 2
        let available = cellFrame.width - leadingPad - 8 - (sorted == nil ? 0 : 14)
        text.draw(with: NSRect(x: cellFrame.minX + leadingPad, y: y, width: min(size.width, max(0, available)),
                               height: size.height),
                  options: [.truncatesLastVisibleLine, .usesLineFragmentOrigin])
        if let ascending = sorted {
            let x = cellFrame.minX + leadingPad + min(size.width, max(0, available)) + 5
            let midY = cellFrame.midY
            let path = NSBezierPath()
            let tip: CGFloat = ascending ? -2 : 2
            path.move(to: NSPoint(x: x, y: midY - tip))
            path.line(to: NSPoint(x: x + 3, y: midY + tip))
            path.line(to: NSPoint(x: x + 6, y: midY - tip))
            path.lineWidth = 1.2
            path.lineCapStyle = .round
            path.lineJoinStyle = .round
            Theme.Tokens.textSecondary.nsColor.setStroke()
            path.stroke()
        }
    }
}
