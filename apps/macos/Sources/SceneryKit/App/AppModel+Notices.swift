import Foundation

/// What shows above a table. Everything that could show is gathered into `NoticeFacts`; `NoticePresenter` picks
/// one system notice and one action result, so at most two blocks sit above a table.
extension AppModel {
    /// Everything that could show above a table of `page` now. `pageNote`: the page has its own line to show (the
    /// Archive's portal line, the catalog's "truncated" line).
    func noticeFacts(page: NoticePage, pageNote: Bool = false) -> NoticeFacts {
        var system = Set<SystemNotice>()
        if error != nil { system.insert(.error) }
        if signInNotice != nil { system.insert(.signIn) }
        if runnerListNotice != nil { system.insert(.runner) }
        if syncNoticeVisible, syncNotice != nil { system.insert(.sync) }
        if launchNotice != nil { system.insert(.launch) }
        var results: [ActionResult: Int] = [:]
        func add(_ notice: ActionResult, showing: Bool) {
            if showing { results[notice] = noticeStamps[notice] ?? 0 }
        }
        // The summary block only counts when it has a line to show.
        let lines = (lastSummary.map(ActionSummarizer.lines) ?? []) + (actionMessage.map { [$0] } ?? [])
        add(.actionSummary, showing: !lines.isEmpty)
        add(.useCopy, showing: useCopyNotice != nil)
        add(.removed, showing: removeNotice != nil)
        add(.addedBack, showing: addBackNotice != nil)
        // The state of the tools being unreadable is a condition, not an event: older than any result.
        add(.syncUnavailable, showing: syncUnavailableNoticeVisible)
        add(.adoptionReport, showing: adoptionNotice != nil)
        add(.pageNote, showing: pageNote)
        return NoticeFacts(system: system, results: results)
    }

    /// The (at most) two notices that show above a table of `page`.
    public func noticeSlots(page: NoticePage, pageNote: Bool = false) -> NoticeSlots {
        NoticePresenter.slots(page: page, facts: noticeFacts(page: page, pageNote: pageNote))
    }

    /// Dismiss on one result notice: only that one goes; the others wait their turn.
    public func dismissNotice(_ notice: ActionResult) {
        switch notice {
        case .actionSummary: lastSummary = nil; actionMessage = nil
        case .useCopy: useCopyNotice = nil
        case .removed: removeNotice = nil
        case .addedBack: addBackNotice = nil
        case .adoptionReport: dismissAdoptionReport()
        case .syncUnavailable, .pageNote: break
        }
    }
}
