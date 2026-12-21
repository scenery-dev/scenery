import SceneryKit
import SwiftUI

/// One copy of a tool as the chooser shows it.
struct CopyOption: Identifiable {
    let id: String
    /// The client's name ("Claude Code", "Shared").
    let title: String
    /// `~`-masked.
    let path: String
    let check: StatusWord?
    /// Extra lines under the check (when it was last changed, which copy Scenery syncs).
    let notes: [String]
    /// Whether "Keep <client> copy" can keep it (the runner refuses to keep a stray in Teams mode).
    let canKeep: Bool
    /// The copy in use now: the one selected first.
    let isCurrent: Bool
}

/// Free choose-a-copy, Teams choose-a-copy and Teams Compare are this one sheet: the copies as radio rows, side by
/// side when two and stacked when more, then how they differ as a red and green split diff.
struct CopyChoiceSheet: View {
    enum Mode {
        /// Keep one: Cancel, then "Keep <client> copy" (the default).
        case choose(onKeep: (String) -> Void, onCancel: () -> Void)
        /// Read-only: "Remove duplicate…" or "Use this copy…" when the row offers them, and "Done" (the default).
        case compare(canUse: Bool, canRemove: Bool, onUse: () -> Void, onRemove: () -> Void, onDone: () -> Void)
    }

    let title: String
    let text: String
    let options: [CopyOption]
    let mode: Mode
    let onShow: (String) -> Void
    /// Reads how the copies differ; the sheet works without it and Keep never waits for it.
    let loadDiff: (() async -> CopyDiffState)?
    @State private var diff: CopyDiffState
    @State private var choice: CopyChoice
    @FocusState private var groupFocused: Bool
    /// With three or more copies: the one the first copy is shown against.
    @State private var against: String

    init(title: String, text: String, options: [CopyOption], mode: Mode, onShow: @escaping (String) -> Void,
         diff: CopyDiffState = .loading, loadDiff: (() async -> CopyDiffState)? = nil) {
        self.title = title
        self.text = text
        self.options = options
        self.mode = mode
        self.onShow = onShow
        self.loadDiff = loadDiff
        _diff = State(initialValue: diff)
        // Nothing is selected unless one copy is really the one in use now.
        _choice = State(initialValue: CopyChoice(options: options.map {
            .init(id: $0.id, title: $0.title, canKeep: $0.canKeep, isCurrent: $0.isCurrent)
        }))
        _against = State(initialValue: options.dropFirst().first?.id ?? options[0].id)
    }

    private var isChoosing: Bool { if case .choose = mode { return true } else { return false } }
    private var left: CopyOption { options[0] }
    private var right: CopyOption {
        options.count > 2 ? (options.first { $0.id == against } ?? options[1]) : options[1]
    }
    private var leftColumn: CopyColumn { CopyColumn(id: left.id, title: left.title) }
    private var rightColumn: CopyColumn { CopyColumn(id: right.id, title: right.title) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ScnDialogTitle(title)
            Text(shown: text)
                .font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
            copies
            if options.count > 2 {
                HStack(spacing: 8) {
                    Text(Copy.text(.compareWith)).font(Theme.Font.body).foregroundColor(Theme.textSecondary)
                    Picker(Copy.text(.compareWith), selection: $against) {
                        ForEach(options.dropFirst()) { Text($0.title).tag($0.id) }
                    }
                    .labelsHidden().fixedSize()
                    .accessibilityLabel(Copy.text(.copyDiffPickCopy))
                }
            }
            ScrollView {
                SplitCompareView(state: diff, left: leftColumn, right: rightColumn)
                    .frame(maxWidth: .infinity, alignment: .topLeading)
            }
            .frame(height: SplitCompareView.estimatedHeight(diff, left: leftColumn, right: rightColumn))
            buttons
        }
        .scnSheet()
        .frame(width: 620)
        .task { if let loadDiff { diff = await loadDiff() } }
    }

    // MARK: The copies

    @ViewBuilder private var copies: some View {
        Group {
            if options.count == 2 {
                HStack(alignment: .top, spacing: 0) {
                    row(options[0])
                    Rectangle().fill(Theme.hairline).frame(width: Theme.Metric.hairline)
                    row(options[1])
                }
                .fixedSize(horizontal: false, vertical: true)
            } else {
                VStack(spacing: 0) {
                    ForEach(Array(options.enumerated()), id: \.offset) { i, o in
                        if i > 0 { Rectangle().fill(Theme.hairline).frame(height: Theme.Metric.hairline) }
                        row(o)
                    }
                }
            }
        }
        .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card).stroke(Theme.hairline, lineWidth: Theme.Metric.hairline))
        .clipShape(RoundedRectangle(cornerRadius: Theme.Metric.card))
        .modifier(RadioGroupKeys(enabled: isChoosing, choice: $choice, focused: $groupFocused))
    }

    private func row(_ o: CopyOption) -> some View {
        let on = isChoosing && o.id == choice.selected
        return HStack(alignment: .top, spacing: 10) {
            if isChoosing { Radio(on: on, enabled: o.canKeep) }
            VStack(alignment: .leading, spacing: 3) {
                Text(shown: o.title).font(Theme.Font.bodyMedium).foregroundColor(Theme.text)
                HStack(spacing: 6) {
                    Text(shown: o.path).font(Theme.Font.monoSmall).foregroundColor(Theme.textSecondary)
                        .lineLimit(1).truncationMode(.middle).shownHelp(o.path)
                    Button { onShow(o.id) } label: {
                        Image(systemName: "folder").font(.system(size: 13)).foregroundColor(Theme.textSecondary)
                    }
                    .buttonStyle(.plain)
                    .help(Copy.text(.showInFinder))
                    .accessibilityLabel(Copy.format(.chooseCopyRevealLabel, o.title))
                }
                if let check = o.check { CheckLabel(word: check) }
                ForEach(o.notes, id: \.self) { note in
                    Text(shown: note).font(Theme.Font.caption).foregroundColor(Theme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .padding(12)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(on ? Theme.accentTint : Color.clear)
        .contentShape(Rectangle())
        .onTapGesture { if isChoosing { choice.select(o.id) } }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Copy.format(.copyDiffColumnLabel, o.title) + ", " + o.path)
        .accessibilityValue(isChoosing ? (on ? Copy.text(.copyChoiceSelected) + ", " : "") + choice.position(of: o.id) : "")
        .accessibilityAddTraits(isChoosing && o.canKeep ? .isButton : [])
        // Selecting is an action of its own (VoiceOver's press), not only the tap gesture above.
        .accessibilityAction { if isChoosing { choice.select(o.id) } }
    }

    // MARK: Buttons

    @ViewBuilder private var buttons: some View {
        switch mode {
        case .choose(let onKeep, let onCancel):
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                Button(Copy.text(.cancel), role: .cancel, action: onCancel)
                    .scnButton(.secondary)
                    .keyboardShortcut(.cancelAction)
                // Return keeps the selected copy; with none selected the button is disabled and Return does nothing.
                Button(choice.keepTitle) { if let id = choice.selected { onKeep(id) } }
                    .scnButton(.primary, isDefault: true)
                    .disabled(!choice.canKeep)
                    .accessibilityLabel(choice.chosen.map { Copy.format(.chooseCopyKeepLabel, $0.title) } ?? choice.keepTitle)
            }
        case .compare(let canUse, let canRemove, let onUse, let onRemove, let onDone):
            HStack(spacing: Theme.Metric.gapSmall) {
                Spacer()
                if canRemove {
                    Button(Copy.text(.removeDuplicateEllipsis), role: .destructive, action: onRemove).scnButton(.destructive)
                } else if canUse {
                    Button(Copy.text(.useCopyButton), action: onUse).scnButton(.secondary)
                }
                Button(Copy.text(.done), action: onDone).scnButton(.primary, isDefault: true)
            }
            // Escape closes it too: Done holds Return, so Escape is a hidden cancel button (not drawn, not read).
            .background(
                Button("", role: .cancel, action: onDone)
                    .keyboardShortcut(.cancelAction)
                    .opacity(0).frame(width: 0, height: 0)
                    .accessibilityHidden(true))
        }
    }
}

/// The copies as one radio group: it takes keyboard focus, the arrow keys move the choice, and Space picks the
/// first copy when none is selected. A focus ring shows around it.
private struct RadioGroupKeys: ViewModifier {
    let enabled: Bool
    @Binding var choice: CopyChoice
    var focused: FocusState<Bool>.Binding

    func body(content: Content) -> some View {
        if enabled {
            content
                .focusable()
                .focused(focused)
                .onMoveCommand { direction in
                    switch direction {
                    case .up, .left: choice.move(by: -1)
                    case .down, .right: choice.move(by: 1)
                    @unknown default: break
                    }
                }
                .overlay(RoundedRectangle(cornerRadius: Theme.Metric.card)
                    .stroke(Theme.accent, lineWidth: 2).opacity(focused.wrappedValue ? 1 : 0).allowsHitTesting(false))
                .background(
                    Button("") { if choice.selected == nil { choice.move(by: 1) } }
                        .keyboardShortcut(.space, modifiers: [])
                        .disabled(!focused.wrappedValue)
                        .opacity(0).frame(width: 0, height: 0).accessibilityHidden(true))
        } else {
            content
        }
    }
}

/// A radio mark: a ring, filled when on.
private struct Radio: View {
    let on: Bool
    let enabled: Bool
    var body: some View {
        ZStack {
            Circle().stroke(on ? Theme.accent : Theme.controlEdge, lineWidth: 1.5)
            if on {
                Circle().fill(Theme.accent)
                Circle().fill(Theme.onAccent).frame(width: 6, height: 6)
            }
        }
        .frame(width: 14, height: 14)
        .padding(.top, 1)
        .opacity(enabled ? 1 : 0.4)
        .accessibilityHidden(true)
    }
}

/// The check's word, with its dot when it has one (Critical red, Warning amber, Not checked a grey ring).
private struct CheckLabel: View {
    let word: StatusWord
    var body: some View {
        HStack(spacing: 6) {
            switch word.tone {
            case .bad: Circle().fill(Theme.danger).frame(width: 7, height: 7)
            case .cue: Circle().fill(Theme.cue).frame(width: 7, height: 7)
            case .busy, .idle: Circle().stroke(Theme.controlEdge, lineWidth: 1.5).frame(width: 7, height: 7)
            case .ok: Circle().fill(Theme.positive).frame(width: 7, height: 7)
            case .none: EmptyView()
            }
            Text(shown: word.word).font(Theme.Font.body)
                .foregroundColor(word.tone == .none || word.tone == .busy ? Theme.textSecondary : Theme.text)
        }
        .accessibilityElement(children: .combine)
    }
}

extension CopyChoiceSheet {
    /// Free mode: the copies a conflict names, read from the scan.
    static func options(for group: ConflictGroup, inventory: Inventory?) -> [CopyOption] {
        let current = Set(group.choice(inventory: inventory).options.filter(\.isCurrent).map(\.id))
        return group.candidates.map { id in
            let item = inventory?.items.first { $0.id == id }
            let row = item.map { RowPresenter.make($0, managementAllowed: true) }
            return CopyOption(
                id: id, title: item.map { ResultsSections.clientTitle($0.client) } ?? id, path: item?.path ?? "",
                check: row.map { CheckWord.make($0.verdict) }, notes: [], canKeep: true,
                isCurrent: current.contains(id))
        }
    }

    /// Teams mode: the copies of one tool that differ.
    static func options(for sheet: ChooseCopyPresentation) -> [CopyOption] {
        sheet.copies.map { copy in
            var notes: [String] = []
            if let modified = copy.modified {
                notes.append(Copy.format(.chooseCopyModified, modified.formatted(date: .abbreviated, time: .shortened)))
            }
            if copy.synced { notes.append(Copy.text(.chooseCopySynced)) }
            else if sheet.isMixed { notes.append(Copy.text(.chooseCopyUseSynced)) }
            return CopyOption(id: copy.id, title: copy.client, path: copy.path, check: copy.check, notes: notes,
                              canKeep: sheet.canKeep(copy), isCurrent: copy.synced)
        }
    }

    /// Teams Compare: this copy first, then the copies it was compared with.
    static func options(for sheet: ComparePresentation, label: (String) -> String?) -> [CopyOption] {
        [CopyOption(id: sheet.hereID, title: label(sheet.hereID) ?? Copy.text(.compareThisCopy), path: sheet.herePath,
                    check: nil, notes: [], canKeep: false, isCurrent: false)]
            + sheet.others.map {
                CopyOption(id: $0.id, title: label($0.id) ?? $0.label, path: $0.path, check: nil, notes: [],
                           canKeep: false, isCurrent: false)
            }
    }
}
