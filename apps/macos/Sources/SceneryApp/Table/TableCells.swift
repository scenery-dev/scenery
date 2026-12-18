import AppKit
import SceneryKit

/// The cell views of the tool table. Plain AppKit: a 13 pt label, a 6 pt dot drawn with the Theme tokens, and
/// the row's quiet "..." with at most one small visible button.
enum TableTone {
    static var text: NSColor { Theme.Tokens.text.nsColor }
    static var secondary: NSColor { Theme.Tokens.textSecondary.nsColor }
    static var tertiary: NSColor { Theme.Tokens.textTertiary.nsColor }
}

private func makeLabel(_ mode: NSLineBreakMode) -> NSTextField {
    let label = NSTextField(labelWithString: "")
    label.font = .systemFont(ofSize: 13)
    label.lineBreakMode = mode
    label.maximumNumberOfLines = 1
    label.usesSingleLineMode = true
    label.cell?.truncatesLastVisibleLine = true
    label.translatesAutoresizingMaskIntoConstraints = false
    label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    return label
}

/// A plain text cell: Kind, Where, Why, Description. Paths truncate in the middle, names at the end.
final class TextCellView: NSTableCellView {
    private let label = makeLabel(.byTruncatingTail)

    override init(frame: NSRect) {
        super.init(frame: frame)
        addSubview(label)
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            label.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        textField = label
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ text: String, color: NSColor, truncation: NSLineBreakMode, help: String? = nil) {
        label.stringValue = text
        label.textColor = color
        label.lineBreakMode = truncation
        label.toolTip = help
    }
}

/// The Name cell: the kind's 13 pt symbol in `kindIcon`, then the name.
final class NameCellView: NSTableCellView {
    private let icon = NSImageView()
    private let label = makeLabel(.byTruncatingTail)

    override init(frame: NSRect) {
        super.init(frame: frame)
        icon.translatesAutoresizingMaskIntoConstraints = false
        icon.imageScaling = .scaleNone
        icon.setAccessibilityElement(false)
        addSubview(icon)
        addSubview(label)
        NSLayoutConstraint.activate([
            icon.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 18),
            icon.widthAnchor.constraint(equalToConstant: 16),
            icon.heightAnchor.constraint(equalToConstant: 16),
            icon.centerYAnchor.constraint(equalTo: centerYAnchor),
            label.leadingAnchor.constraint(equalTo: icon.trailingAnchor, constant: 8),
            label.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        textField = label
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ name: String, symbol: String, dimmed: Bool) {
        label.stringValue = name
        label.textColor = dimmed ? TableTone.tertiary : TableTone.text
        let image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
            .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 13, weight: .regular))
        icon.image = image
        icon.contentTintColor = dimmed ? TableTone.tertiary : Theme.Tokens.kindIcon.nsColor
    }
}

/// The 6 pt status dot (a ring for "busy", a ring-edged amber for the cue).
private final class DotView: NSView {
    var tone: StatusTone = .none { didSet { needsDisplay = true } }
    var dimmed = false { didSet { needsDisplay = true } }
    override var isFlipped: Bool { true }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        let dot = NSRect(x: (bounds.width - 6) / 2, y: (bounds.height - 6) / 2, width: 6, height: 6)
        func fill(_ token: ThemeToken) {
            (dimmed ? TableTone.tertiary : token.nsColor).setFill()
            NSBezierPath(ovalIn: dot).fill()
        }
        switch tone {
        case .ok: fill(Theme.Tokens.positive)
        case .cue:
            fill(Theme.Tokens.cue)
            Theme.Tokens.cueRing.nsColor.setStroke()
            let ring = NSBezierPath(ovalIn: dot.insetBy(dx: 0.25, dy: 0.25))
            ring.lineWidth = 0.5
            ring.stroke()
        case .bad: fill(Theme.Tokens.danger)
        case .idle: fill(Theme.Tokens.idle)
        case .busy:
            (dimmed ? TableTone.tertiary : Theme.Tokens.idle.nsColor).setStroke()
            let ring = NSBezierPath(ovalIn: dot.insetBy(dx: -0.25, dy: -0.25).insetBy(dx: 0.75, dy: 0.75))
            ring.lineWidth = 1.5
            ring.stroke()
        case .none: break
        }
    }
}

/// A typed status: the dot (when it has one) and the word.
final class StatusCellView: NSTableCellView {
    private let dot = DotView()
    private let label = makeLabel(.byTruncatingTail)
    private var leading: NSLayoutConstraint!

    override init(frame: NSRect) {
        super.init(frame: frame)
        dot.translatesAutoresizingMaskIntoConstraints = false
        addSubview(dot)
        addSubview(label)
        leading = label.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8)
        NSLayoutConstraint.activate([
            dot.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            dot.widthAnchor.constraint(equalToConstant: 8),
            dot.heightAnchor.constraint(equalToConstant: 16),
            dot.centerYAnchor.constraint(equalTo: centerYAnchor),
            leading,
            label.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
            label.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        textField = label
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ status: StatusWord, dimmed: Bool, help: String? = nil) {
        label.stringValue = status.word
        let plain = status.tone == .none
        label.textColor = dimmed ? TableTone.tertiary : (plain ? TableTone.secondary : TableTone.text)
        dot.tone = status.tone
        dot.dimmed = dimmed
        dot.isHidden = plain
        leading.constant = plain ? 8 : 20
        setAccessibilityLabel(status.word)
        // A long word (a Why with its finding) truncates in the cell; the whole of it is the tooltip, or the
        // row's own help (why a catalog item cannot be installed).
        toolTip = help ?? status.word
    }
}

/// The small arrow that marks an item which opens a page outside the app (the portal, GitHub).
enum ExternalLinkArrow {
    static let image: NSImage? = NSImage(systemSymbolName: "arrow.up.right", accessibilityDescription: nil)?
        .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 9, weight: .medium))
}

/// The action column: at most one small visible button, then the quiet "..." (muted on every row).
final class ActionsCellView: NSTableCellView {
    private let stack = NSStackView()
    private let button = NSButton(title: "", target: nil, action: nil)
    private let more = NSButton(title: "", target: nil, action: nil)
    var onButton: (() -> Void)?
    var onMore: ((NSView) -> Void)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        button.bezelStyle = .rounded
        button.controlSize = .small
        button.font = .systemFont(ofSize: 11)
        button.target = self
        button.action = #selector(buttonClicked)
        more.isBordered = false
        more.imagePosition = .imageOnly
        more.image = NSImage(systemSymbolName: "ellipsis", accessibilityDescription: nil)?
            .withSymbolConfiguration(NSImage.SymbolConfiguration(pointSize: 13, weight: .regular))
        more.contentTintColor = TableTone.tertiary
        more.target = self
        more.action = #selector(moreClicked)
        more.translatesAutoresizingMaskIntoConstraints = false
        more.focusRingType = .none
        stack.orientation = .horizontal
        stack.spacing = 4
        stack.alignment = .centerY
        stack.translatesAutoresizingMaskIntoConstraints = false
        stack.addArrangedSubview(button)
        stack.addArrangedSubview(more)
        addSubview(stack)
        NSLayoutConstraint.activate([
            more.widthAnchor.constraint(equalToConstant: 22),
            more.heightAnchor.constraint(equalToConstant: 22),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(button spec: RowButton?, moreLabel: String, hasMenu: Bool = true, onButton: @escaping () -> Void,
                   onMore: @escaping (NSView) -> Void) {
        self.onButton = onButton
        self.onMore = onMore
        button.isHidden = spec == nil
        if let spec {
            button.title = spec.title
            // A link out of the app: the arrow is an image, not a character in the title.
            let linksOut = spec.action == .row(.openInPortal)
            button.image = linksOut ? ExternalLinkArrow.image : nil
            button.imagePosition = linksOut ? .imageTrailing : .noImage
            button.isEnabled = spec.enabled
            button.setAccessibilityLabel(spec.accessibilityLabel)
        }
        more.isHidden = !hasMenu
        more.toolTip = moreLabel
        more.setAccessibilityLabel(moreLabel)
    }

    @objc private func buttonClicked() { onButton?() }
    @objc private func moreClicked() { onMore?(more) }
}
