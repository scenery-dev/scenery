import Foundation

/// The choice a copy chooser holds: which copy is selected, moved by arrow keys or a click, and what the primary
/// button says and can do. Nothing is selected unless one copy is really the one in use now (Teams' synced copy,
/// free mode's managed copy): then the primary reads "Keep selected copy", is disabled, and Return does nothing.
public struct CopyChoice: Equatable {
    public struct Option: Equatable {
        public let id: String
        public let title: String
        /// "Keep <client> copy" can keep it (the runner refuses to keep a stray in Teams mode).
        public let canKeep: Bool
        /// The copy Scenery already uses.
        public let isCurrent: Bool

        public init(id: String, title: String, canKeep: Bool, isCurrent: Bool) {
            self.id = id
            self.title = title
            self.canKeep = canKeep
            self.isCurrent = isCurrent
        }
    }

    public let options: [Option]
    public private(set) var selected: String?

    public init(options: [Option]) {
        self.options = options
        selected = options.first { $0.isCurrent && $0.canKeep }?.id
    }

    public var chosen: Option? { options.first { $0.id == selected } }

    /// The primary button's title.
    public var keepTitle: String {
        chosen.map { Copy.format(.chooseCopyKeep, $0.title) } ?? Copy.text(.chooseCopyKeepSelected)
    }

    public var canKeep: Bool { chosen?.canKeep == true }

    /// A click, or Space on a focused row. A copy that cannot be kept is not selectable.
    public mutating func select(_ id: String) {
        if options.first(where: { $0.id == id })?.canKeep == true { selected = id }
    }

    /// An arrow key: down and right move to the next copy that can be kept, up and left to the previous; with
    /// nothing selected, forward picks the first and back the last. It stops at the ends.
    public mutating func move(by step: Int) {
        let keepable = options.filter(\.canKeep)
        guard !keepable.isEmpty, step != 0 else { return }
        guard let index = keepable.firstIndex(where: { $0.id == selected }) else {
            selected = (step > 0 ? keepable.first : keepable.last)?.id
            return
        }
        selected = keepable[max(0, min(keepable.count - 1, index + (step > 0 ? 1 : -1)))].id
    }

    /// "1 of 2", for VoiceOver.
    public func position(of id: String) -> String {
        let n = (options.firstIndex { $0.id == id } ?? 0) + 1
        return Copy.format(.copyChoicePosition, n, options.count)
    }
}

extension ChooseCopyPresentation {
    /// Teams: the user's own synced copy is the one in use now; only it can be kept when the other is a stray.
    public var choice: CopyChoice {
        CopyChoice(options: copies.map { .init(id: $0.id, title: $0.client, canKeep: canKeep($0), isCurrent: $0.synced) })
    }
}

extension ConflictGroup {
    /// Free mode: the copy Scenery already manages is the one in use now; with none managed, nothing is.
    public func choice(inventory: Inventory?) -> CopyChoice {
        CopyChoice(options: candidates.map { id in
            let item = inventory?.items.first { $0.id == id }
            return .init(id: id, title: item.map { ResultsSections.clientTitle($0.client) } ?? id, canKeep: true,
                         isCurrent: item?.state == .managed)
        })
    }
}
