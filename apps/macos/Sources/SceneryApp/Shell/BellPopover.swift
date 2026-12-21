import AppKit
import SceneryKit
import SwiftUI

/// The popover's content: one line per waiting tool (kind icon, name, the one fix button; the Why under it), then
/// "Show all N" when more than five wait, or the single "No action needed" line. The rows, their buttons and their
/// order come from `ActionNeededBell` (the Action needed page's own); this only draws them. It reads the model, so
/// it follows the list while it is open.
struct BellPopoverView: View {
    @ObservedObject var model: AppModel
    let close: () -> Void

    static let width: CGFloat = 360

    var body: some View {
        let bell = model.actionNeededBell
        VStack(spacing: 0) {
            if let empty = bell.emptyLine {
                Text(shown: empty)
                    .font(Theme.Font.body)
                    .foregroundColor(Theme.textSecondary)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 14)
            } else {
                ForEach(bell.rows) { row in
                    BellRowView(row: row, busy: model.isBusy, open: open, fix: fix)
                }
                if let title = bell.showAllTitle {
                    Button(action: showAll) {
                        HStack {
                            Text(shown: title).font(Theme.Font.body).foregroundColor(Theme.accentText)
                            Spacer(minLength: 0)
                            Image(systemName: "chevron.right")
                                .font(Theme.Font.captionMedium).foregroundColor(Theme.textTertiary)
                        }
                        .padding(.horizontal, 10).padding(.vertical, 8)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .overlay(Rectangle().fill(Theme.hairline).frame(height: Theme.Metric.hairline), alignment: .top)
                    .padding(.top, 4)
                    .accessibilityLabel(title)
                }
            }
        }
        .padding(6)
        .frame(width: Self.width)
        // Solid, so nothing behind the window shows through the system's translucent popover material.
        .background(Theme.surface)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(ActionNeededBell.label)
    }

    /// A press closes the popover, then does what the page's button does.
    private func fix(_ row: ActionNeededRow) {
        close()
        Task { await model.performActionNeeded(row) }
    }

    /// A click on the row outside its button opens the tool's page, as a click on the page's row does.
    private func open(_ row: ActionNeededRow) {
        close()
        if let id = row.ids.first { model.showDetail(id) }
    }

    private func showAll() {
        close()
        model.selectSidebar(.category(.needsYou))
    }
}

private struct BellRowView: View {
    let row: BellRow
    let busy: Bool
    let open: (ActionNeededRow) -> Void
    let fix: (ActionNeededRow) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 8) {
                Image(systemName: ResultsView.symbol(row.kindLabel))
                    .font(Theme.Font.body).foregroundColor(Theme.kindIcon)
                    .frame(width: 16).accessibilityHidden(true)
                Text(shown: row.name).font(Theme.Font.bodyMedium).foregroundColor(Theme.text)
                    .lineLimit(1).truncationMode(.tail)
                Spacer(minLength: 8)
                if let button = row.button { fixButton(button) }
            }
            // At most two lines, then the tail is cut; the whole text is the tooltip. The button stays on the name line.
            HStack(alignment: .top, spacing: 6) {
                if row.showsDot { StatusDot(tone: row.why.tone).padding(.top, 4).accessibilityHidden(true) }
                Text(shown: row.why.word).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
                    .lineLimit(2).truncationMode(.tail)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.leading, 24)
            .shownHelp(row.why.word)
        }
        .padding(.leading, 10).padding(.trailing, 8).padding(.vertical, 8)
        .contentShape(Rectangle())
        .onTapGesture { open(row.row) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel([row.name, row.kindLabel, row.why.word].joined(separator: ", "))
    }

    /// Same words, ellipsis and leaves-the-app arrow as the page's button (`ActionNeededButton.title`), and it is
    /// disabled while a command runs unless it only opens a page (as the page's is).
    private func fixButton(_ button: ActionNeededButton) -> some View {
        let enabled = !busy || button.worksWhileBusy
        return Button { fix(row.row) } label: {
            HStack(spacing: 4) {
                Text(shown: button.title)
                if button == .openInPortal {
                    Image(systemName: "arrow.up.right").font(.system(size: 10, weight: .medium))
                }
            }
        }
        .buttonStyle(BellFixButtonStyle())
        .disabled(!enabled)
        .accessibilityLabel(Copy.format(.rowButtonNamed, button.title, row.name))
    }
}

/// The small grey pill of a popover row.
private struct BellFixButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Theme.Font.body)
            .foregroundColor(Theme.text)
            .padding(.horizontal, Theme.Metric.pillHorizontal)
            .frame(minHeight: Theme.Metric.pillHeight)
            .background(Capsule().fill(Theme.fill.opacity(configuration.isPressed ? 2 : 1)))
            .opacity(isEnabled ? 1 : Theme.Metric.disabledOpacity)
            .contentShape(Capsule())
    }
}

/// The toolbar's bell button: space or Return opens the popover (an AppKit button answers Space itself).
private final class BellButton: NSButton {
    override var acceptsFirstResponder: Bool { true }

    override func keyDown(with event: NSEvent) {
        // Return (36) and keypad Enter (76).
        if event.keyCode == 36 || event.keyCode == 76 { performClick(nil) } else { super.keyDown(with: event) }
    }
}

/// The amber count at the bell's top-right corner.
private final class BellBadge: NSView {
    private let label = NSTextField(labelWithString: "")

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.cornerRadius = 8
        label.font = Theme.Font.NS.captionMedium
        label.alignment = .center
        label.translatesAutoresizingMaskIntoConstraints = false
        addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: centerXAnchor),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
            widthAnchor.constraint(greaterThanOrEqualToConstant: 16),
            heightAnchor.constraint(equalToConstant: 16),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 4),
        ])
        setAccessibilityElement(false)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func updateLayer() {
        layer?.backgroundColor = Theme.Tokens.cue.nsColor.cgColor
    }

    override var wantsUpdateLayer: Bool { true }

    func show(_ count: Int?) {
        isHidden = count == nil
        label.stringValue = count.map(String.init) ?? ""
        label.textColor = Theme.Tokens.onCue.nsColor
    }

    override func viewDidChangeEffectiveAppearance() { needsDisplay = true }
}

/// The toolbar's Action needed bell and its popover. One popover, transient (an outside click or Esc closes it); the
/// keyboard goes back to where it was when it closes.
@MainActor
final class BellController: NSObject, NSPopoverDelegate {
    nonisolated static let identifier = NSToolbarItem.Identifier("scenery.action-needed")

    private let model: AppModel
    private let button = BellButton(title: "", target: nil, action: nil)
    private let badge = BellBadge(frame: .zero)
    private let container = NSView(frame: NSRect(x: 0, y: 0, width: 40, height: 28))
    private let popover = NSPopover()
    private let hosting: NSHostingController<BellPopoverView>
    private weak var returnFocus: NSResponder?
    private var restoresFocus = true
    private(set) lazy var item: NSToolbarItem = makeItem()

    init(model: AppModel) {
        self.model = model
        hosting = NSHostingController(rootView: BellPopoverView(model: model, close: {}))
        super.init()
        hosting.rootView = BellPopoverView(model: model, close: { [weak self] in self?.close() })
        popover.behavior = .transient
        popover.animates = true
        popover.contentViewController = hosting
        popover.delegate = self
        button.bezelStyle = .texturedRounded
        button.image = NSImage(systemSymbolName: "bell", accessibilityDescription: ActionNeededBell.label)
        button.imagePosition = .imageOnly
        button.target = self
        button.action = #selector(toggle)
        button.toolTip = ActionNeededBell.label
        button.translatesAutoresizingMaskIntoConstraints = false
        badge.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(button)
        container.addSubview(badge)
        NSLayoutConstraint.activate([
            container.widthAnchor.constraint(equalToConstant: 40),
            container.heightAnchor.constraint(equalToConstant: 28),
            button.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            button.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            button.topAnchor.constraint(equalTo: container.topAnchor),
            button.bottomAnchor.constraint(equalTo: container.bottomAnchor),
            badge.topAnchor.constraint(equalTo: container.topAnchor, constant: -4),
            badge.trailingAnchor.constraint(equalTo: container.trailingAnchor, constant: 2),
        ])
        refresh()
    }

    private func makeItem() -> NSToolbarItem {
        let item = NSToolbarItem(itemIdentifier: Self.identifier)
        item.view = container
        item.label = ActionNeededBell.label
        item.paletteLabel = ActionNeededBell.label
        item.toolTip = ActionNeededBell.label
        item.autovalidates = false
        let overflow = NSMenuItem(title: ActionNeededBell.label, action: #selector(toggle), keyEquivalent: "")
        overflow.target = self
        item.menuFormRepresentation = overflow
        return item
    }

    var isShown: Bool { popover.isShown }

    /// The badge, the spoken value and, while the popover is open, its height follow the model.
    func refresh() {
        let bell = model.actionNeededBell
        badge.show(bell.badgeCount)
        button.setAccessibilityLabel(ActionNeededBell.label)
        button.setAccessibilityValue(bell.accessibilityValue)
        if popover.isShown {
            hosting.view.layoutSubtreeIfNeeded()
            let size = hosting.view.fittingSize
            if size.height > 0, abs(popover.contentSize.height - size.height) > 0.5 {
                popover.contentSize = NSSize(width: BellPopoverView.width, height: size.height)
            }
        }
    }

    @objc func toggle() {
        if popover.isShown { close(); return }
        returnFocus = button.window?.firstResponder
        hosting.view.layoutSubtreeIfNeeded()
        popover.contentSize = NSSize(width: BellPopoverView.width, height: hosting.view.fittingSize.height)
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: belowEdge())
    }

    /// The edge of the button that faces down the screen. `NSRectEdge.minY` is the button's own lower edge only in
    /// an unflipped view; a toolbar item's view can sit in a flipped one, where `.minY` is the top and the popover
    /// opened above the bell, outside the window. The two edges are compared in window coordinates (unflipped).
    private func belowEdge() -> NSRectEdge {
        let low = button.convert(NSPoint(x: 0, y: button.bounds.minY), to: nil).y
        let high = button.convert(NSPoint(x: 0, y: button.bounds.maxY), to: nil).y
        return low <= high ? .minY : .maxY
    }

    /// Closes for a press inside the popover (a fix button, a row, Show all): a sheet or page takes the keyboard.
    func close() {
        guard popover.isShown else { return }
        restoresFocus = false
        popover.performClose(nil)
    }

    func popoverDidClose(_ notification: Notification) {
        defer { restoresFocus = true; returnFocus = nil }
        // Esc or a click outside: the keyboard goes back to where it was (the button when nothing held it).
        guard restoresFocus, let window = button.window else { return }
        window.makeFirstResponder(returnFocus ?? button)
    }
}
