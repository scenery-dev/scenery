import AppKit
import SceneryKit
import SwiftUI

/// One drawn row of the sidebar: the item plus everything its cell shows.
struct SidebarRowData: Equatable {
    let item: SidebarItem
    let title: String
    let symbol: String?
    let count: Int?
    /// Action needed with something waiting: an amber dot beside the number.
    let cue: Bool
    let tooltip: String?
    let accessibilityLabel: String
}

/// A right-click entry of a sidebar row.
struct SidebarMenuEntry {
    let title: String
    var enabled = true
    /// Opens a page outside the app: the item shows the external-link arrow.
    var linksOut = false
    let perform: () -> Void
}

/// The sidebar as a native source list: an `NSTableView` in `.sourceList` style, 32 pt rows, the shared
/// `TableRowView` for the teal selection, arrow keys over every row but headers and separators.
struct SidebarList: NSViewRepresentable {
    let rows: [SidebarRowData]
    /// The row the model highlights.
    let selected: SidebarItem?
    /// A click, or an arrow key landing on a row.
    let onSelect: (SidebarItem) -> Void
    let menu: (SidebarItem) -> [SidebarMenuEntry]
    var accessibilityTitle = ""
    /// Draw an opaque `Theme.sidebar` fill (the snapshot tool: `NSVisualEffectView` does not draw in `cacheDisplay`).
    var opaque = false

    func makeCoordinator() -> SidebarListCoordinator { SidebarListCoordinator(self) }

    func makeNSView(context: Context) -> NSScrollView {
        let table = Self.makeTable(coordinator: context.coordinator)
        table.setAccessibilityLabel(accessibilityTitle)
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
        context.coordinator.update(self)
        return scroll
    }

    static func makeTable(coordinator: SidebarListCoordinator) -> SidebarNSTableView {
        let table = SidebarNSTableView()
        table.coordinator = coordinator
        coordinator.table = table
        table.dataSource = coordinator
        table.delegate = coordinator
        table.addTableColumn(NSTableColumn(identifier: NSUserInterfaceItemIdentifier("sidebar")))
        table.headerView = nil
        table.style = .sourceList
        table.intercellSpacing = .zero
        table.rowHeight = SidebarMetrics.rowHeight
        table.backgroundColor = .clear
        table.allowsMultipleSelection = false
        table.allowsEmptySelection = true
        table.allowsTypeSelect = true
        table.floatsGroupRows = false
        table.selectionHighlightStyle = .regular
        table.focusRingType = .none
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        return table
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.update(self)
        scroll.drawsBackground = opaque
        scroll.backgroundColor = Theme.Tokens.sidebar.nsColor
    }
}

enum SidebarMetrics {
    static let rowHeight: CGFloat = 32
    static let headerHeight: CGFloat = 28
    static let separatorHeight: CGFloat = 17
}

final class SidebarListCoordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    var parent: SidebarList
    weak var table: SidebarNSTableView?
    private(set) var rows: [SidebarRowData] = []
    /// Set while the coordinator itself changes the selection, so it is not echoed to the model.
    private var syncing = false

    init(_ parent: SidebarList) { self.parent = parent }

    func update(_ new: SidebarList) {
        parent = new
        guard let table else { return }
        syncing = true
        defer { syncing = false }
        if new.rows != rows {
            rows = new.rows
            table.reloadData()
        }
        applySelection()
    }

    /// Shows the model's row as selected (nothing when the model's page has no row, such as the Marketplace page).
    private func applySelection() {
        guard let table else { return }
        let index = parent.selected.flatMap { item in rows.firstIndex { $0.item == item } }
        let wanted = index.map { IndexSet(integer: $0) } ?? IndexSet()
        if table.selectedRowIndexes != wanted { table.selectRowIndexes(wanted, byExtendingSelection: false) }
    }

    // MARK: Data source and delegate

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool {
        if case .sectionHeader = rows[row].item { return true }
        return false
    }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        switch rows[row].item {
        case .sectionHeader: return SidebarMetrics.headerHeight
        case .separator: return SidebarMetrics.separatorHeight
        default: return SidebarMetrics.rowHeight
        }
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let view = TableRowView()
        // The label lives on the row view only; the cell inside it stays quiet so VoiceOver reads a row once.
        if rows.indices.contains(row), !rows[row].accessibilityLabel.isEmpty {
            view.setAccessibilityLabel(rows[row].accessibilityLabel)
        }
        return view
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard rows.indices.contains(row) else { return nil }
        let data = rows[row]
        switch data.item {
        case .separator:
            return SidebarSeparatorView()
        case .sectionHeader:
            let view = SidebarHeaderView()
            view.configure(data.title)
            return view
        default:
            let view = SidebarRowCellView()
            view.configure(data)
            return view
        }
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        rows.indices.contains(row) && rows[row].item.isSelectable
    }

    func tableView(_ tableView: NSTableView, typeSelectStringFor tableColumn: NSTableColumn?, row: Int) -> String? {
        rows.indices.contains(row) && rows[row].item.isSelectable ? rows[row].title : nil
    }

    /// Arrow keys (and a click on another row, which `SidebarNSTableView.mouseDown` handles itself).
    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !syncing, let table, !table.isTrackingClick else { return }
        let row = table.selectedRow
        guard rows.indices.contains(row) else { return }
        // "Add repository..." opens its sheet on a click or Return/Space, never while arrowing past it.
        if rows[row].item == .addRepository { return }
        choose(rows[row].item)
    }

    /// Shows the page for a row. "Add repository…" opens its sheet and the highlight goes back to where it was.
    func choose(_ item: SidebarItem) {
        parent.onSelect(item)
        if item == .addRepository {
            syncing = true
            applySelection()
            syncing = false
        }
    }

    func item(atRow row: Int) -> SidebarItem? {
        rows.indices.contains(row) && rows[row].item.isSelectable ? rows[row].item : nil
    }

    func makeMenu(forRow row: Int) -> NSMenu? {
        guard let item = item(atRow: row) else { return nil }
        let entries = parent.menu(item)
        guard !entries.isEmpty else { return nil }
        let menu = NSMenu()
        menu.autoenablesItems = false
        for entry in entries {
            let menuItem = NSMenuItem(title: entry.title, action: #selector(pick(_:)), keyEquivalent: "")
            menuItem.target = self
            menuItem.isEnabled = entry.enabled
            if entry.linksOut { menuItem.image = ExternalLinkArrow.image }
            menuItem.representedObject = Box(entry.perform)
            menu.addItem(menuItem)
        }
        return menu
    }

    private final class Box: NSObject {
        let run: () -> Void
        init(_ run: @escaping () -> Void) { self.run = run }
    }

    @objc private func pick(_ sender: NSMenuItem) { (sender.representedObject as? Box)?.run() }
}

final class SidebarNSTableView: NSTableView {
    weak var coordinator: SidebarListCoordinator?
    /// True while `mouseDown` runs, so the selection change it causes is handled once, there.
    private(set) var isTrackingClick = false
    /// True after a mouse click on a row until a key is pressed in the sidebar or it loses the keyboard: the page
    /// the click opened takes the keyboard (its table asks `KeyboardRouting.tableMayTakeKeyboard`).
    var handsKeyboardToPage = false

    override var acceptsFirstResponder: Bool { true }

    /// A click on any row (also the one already highlighted) shows that page and leaves any detail page.
    override func mouseDown(with event: NSEvent) {
        let row = self.row(at: convert(event.locationInWindow, from: nil))
        guard let coordinator, let item = coordinator.item(atRow: row) else {
            super.mouseDown(with: event)
            return
        }
        isTrackingClick = true
        super.mouseDown(with: event)
        isTrackingClick = false
        coordinator.choose(item)
        // A click is "go to that page": its table takes the keyboard (now if it is already there, else when it
        // appears). "Add repository…" opens a sheet and leaves the page and the keyboard alone.
        guard item != .addRepository else { handsKeyboardToPage = false; return }
        handsKeyboardToPage = true
        // Looked for after the page had a turn to build (and once more a turn later); a page with no table
        // leaves the keyboard in the sidebar, which forgets the click.
        func handOver(attempt: Int) {
            DispatchQueue.main.async { [weak self] in
                guard let self, self.handsKeyboardToPage, let window = self.window, window.firstResponder === self else { return }
                if let table = window.contentView?.firstDescendant(of: ToolNSTableView.self) {
                    window.makeFirstResponder(table)
                } else if attempt < 1 {
                    handOver(attempt: attempt + 1)
                } else {
                    self.handsKeyboardToPage = false
                }
            }
        }
        handOver(attempt: 0)
    }

    override func resignFirstResponder() -> Bool {
        handsKeyboardToPage = false
        return super.resignFirstResponder()
    }

    /// Return, Enter and Space on "Add repository..." open its sheet.
    override func keyDown(with event: NSEvent) {
        handsKeyboardToPage = false
        let plain = event.modifierFlags.intersection([.command, .shift, .control, .option]).isEmpty
        if plain, [36, 76, 49].contains(event.keyCode), let coordinator, coordinator.item(atRow: selectedRow) == .addRepository {
            coordinator.choose(.addRepository)
            return
        }
        super.keyDown(with: event)
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        coordinator?.makeMenu(forRow: row(at: convert(event.locationInWindow, from: nil)))
    }
}

// MARK: Cells

private func sidebarLabel(size: CGFloat, weight: NSFont.Weight = .regular) -> NSTextField {
    let label = NSTextField(labelWithString: "")
    label.font = .systemFont(ofSize: size, weight: weight)
    label.lineBreakMode = .byTruncatingTail
    label.maximumNumberOfLines = 1
    label.usesSingleLineMode = true
    label.cell?.truncatesLastVisibleLine = true
    return label
}

/// A row: a 14 pt symbol in `accent`, the title at 13 pt, and at the end an optional 8 pt `cue` dot and a 12 pt
/// count in `textSecondary`, right aligned. Laid out by hand.
final class SidebarRowCellView: NSTableCellView {
    private let icon = NSImageView()
    private let title = sidebarLabel(size: 13)
    private let count = sidebarLabel(size: 12)
    private let dot = SidebarCueDot()
    private var hasCount = false
    private var hasCue = false

    /// The source list insets its row cells by about 16 pt itself; headers and separators are not inset.
    static let leading: CGFloat = 4
    static let trailing: CGFloat = 12
    static let edge: CGFloat = 20
    static let iconSize: CGFloat = 18

    override init(frame: NSRect) {
        super.init(frame: frame)
        icon.imageScaling = .scaleNone
        icon.setAccessibilityElement(false)
        count.alignment = .right
        count.setContentHuggingPriority(.required, for: .horizontal)
        count.setContentCompressionResistancePriority(.required, for: .horizontal)
        count.textColor = Theme.Tokens.textSecondary.nsColor
        count.font = .monospacedDigitSystemFont(ofSize: 12, weight: .regular)
        dot.isHidden = true
        [icon, title, count, dot].forEach(addSubview)
        textField = title
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ data: SidebarRowData) {
        let isAdd = data.item == .addRepository
        title.stringValue = data.title
        title.textColor = isAdd ? Theme.Tokens.textTertiary.nsColor : Theme.Tokens.text.nsColor
        title.lineBreakMode = .byTruncatingTail
        if let symbol = data.symbol {
            icon.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
                .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 14, weight: .regular))
        }
        icon.contentTintColor = isAdd ? Theme.Tokens.textTertiary.nsColor : Theme.Tokens.accent.nsColor
        hasCount = data.count != nil
        hasCue = data.cue && hasCount
        count.stringValue = data.count.map(String.init) ?? ""
        count.isHidden = !hasCount
        dot.isHidden = !hasCue
        toolTip = data.tooltip
        setAccessibilityElement(false)
        [icon, title, count, dot].forEach { $0.setAccessibilityElement(false) }
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let h = bounds.height
        icon.frame = NSRect(x: Self.leading, y: (h - Self.iconSize) / 2, width: Self.iconSize, height: Self.iconSize)
        var right = bounds.width - Self.trailing
        if hasCount {
            let width = ceil(count.intrinsicContentSize.width) + 4
            let size = count.intrinsicContentSize.height
            count.frame = NSRect(x: right - width, y: (h - size) / 2, width: width, height: size)
            right -= width
        }
        if hasCue {
            right -= 6
            dot.frame = NSRect(x: right - 8, y: (h - 8) / 2, width: 8, height: 8)
            right -= 8 + 6
        } else if hasCount {
            right -= 6
        }
        let textHeight = title.intrinsicContentSize.height
        let x = Self.leading + Self.iconSize + 8
        title.frame = NSRect(x: x, y: (h - textHeight) / 2, width: max(0, right - x), height: textHeight)
    }
}

/// The 8 pt amber dot: "waiting on you", never red.
final class SidebarCueDot: NSView {
    override func draw(_ dirtyRect: NSRect) {
        Theme.Tokens.cue.nsColor.setFill()
        NSBezierPath(ovalIn: bounds).fill()
    }
}

/// A section header ("Marketplace"): 11 pt medium in `textSecondary`, not selectable.
final class SidebarHeaderView: NSTableCellView {
    private let label = sidebarLabel(size: 11, weight: .medium)

    override init(frame: NSRect) {
        super.init(frame: frame)
        label.textColor = Theme.Tokens.textSecondary.nsColor
        addSubview(label)
        textField = label
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ text: String) {
        label.stringValue = text
        setAccessibilityElement(false)
        label.setAccessibilityElement(false)
    }

    override func layout() {
        super.layout()
        let size = label.intrinsicContentSize
        label.frame = NSRect(x: SidebarRowCellView.edge, y: bounds.height - size.height - 4,
                             width: max(0, bounds.width - 2 * SidebarRowCellView.edge),
                             height: size.height)
    }
}

/// The hairline above the Archive.
final class SidebarSeparatorView: NSView {
    override func draw(_ dirtyRect: NSRect) {
        Theme.Tokens.hairline.nsColor.setFill()
        NSRect(x: 0, y: bounds.midY, width: bounds.width,
               height: Theme.Metric.hairline).fill()
    }

    override func isAccessibilityElement() -> Bool { false }
}

extension NSView {
    /// The first view of this class below this one (depth first).
    func firstDescendant<V: NSView>(of type: V.Type) -> V? {
        for sub in subviews {
            if let hit = sub as? V { return hit }
            if let hit = sub.firstDescendant(of: type) { return hit }
        }
        return nil
    }
}
