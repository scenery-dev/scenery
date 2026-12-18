import Foundation

/// A row the toolbar search can match: by its name.
public protocol NameSearchable {
    var searchName: String { get }
}

extension RowPresentation: NameSearchable { public var searchName: String { name } }
extension ListRow: NameSearchable { public var searchName: String { name } }
extension ActionNeededRow: NameSearchable { public var searchName: String { name } }
extension CatalogRow: NameSearchable { public var searchName: String { name } }
extension ArchiveListRow: NameSearchable {
    public var searchName: String {
        switch self {
        case .archived(let r): return r.name
        case .addedBack(let r): return r.row.name
        }
    }
}

extension ResultsSections {
    /// The rows whose name contains the query (case and accents ignored, surrounding spaces dropped). An empty
    /// query keeps every row; the order is the rows' own.
    public static func filter<R: NameSearchable>(_ rows: [R], query: String) -> [R] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !needle.isEmpty else { return rows }
        return rows.filter { $0.searchName.range(of: needle, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
    }
}

/// The toolbar search: one query for the table on screen. It filters by name on every page built on the tool table
/// (All tools and the kind lists, Action needed, the Archive, a repository's catalog). A selection never holds a row
/// that is not showing, and the query is dropped when the page changes.
extension AppModel {
    public var searchQuery: String { searchText }

    /// A query is typed.
    public var searchActive: Bool { !searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// The search field is in the toolbar: a page with a table to filter is on screen (not a tool's page, not an
    /// empty list, empty Action needed or empty Archive). The rows counted are those before the query, so a query
    /// that matches nothing keeps its field.
    public var showsSearch: Bool {
        guard resultsShowing, detail == nil else { return false }
        if catalogShowing { return catalogDetail == nil && !catalogRowsBeforeSearch.isEmpty }
        switch sidebarSelection {
        case .needsYou: return !actionNeededRows.isEmpty
        case .archive: return archiveError == nil && archive != nil && !archiveListRows.isEmpty
        default: return !listRows(rowsBeforeSearch).isEmpty
        }
    }

    /// The empty state's line when the query matches nothing on the page, naming the query.
    public var searchNoMatchLine: String {
        Copy.format(.searchNoMatches, searchText.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    public func setSearchQuery(_ text: String) { searchText = text }

    /// What the page lists before the query is applied.
    public var listedRowsBeforeSearch: [RowPresentation] { rowsBeforeSearch }

    /// The kind list's table rows (tools and this page's removed rows) under the query.
    public var shownListRows: [ListRow] {
        ResultsSections.filter(listRows(rowsBeforeSearch), query: searchText)
    }

    /// Action needed's table rows under the query. The sidebar count and the menu bar stay on `actionNeededRows`.
    public var shownActionNeededRows: [ActionNeededRow] {
        ResultsSections.filter(actionNeededRows, query: searchText)
    }

    /// The Archive's table rows under the query.
    public var shownArchiveListRows: [ArchiveListRow] {
        ResultsSections.filter(archiveListRows, query: searchText)
    }
}

/// Runner words shown to the user: one short line, with the home folder masked.
public enum RunnerText {
    /// At most the first non-empty line, the home directory written as "~", cut at 120 characters with an
    /// ellipsis; nil when nothing useful is left.
    public static func detail(_ raw: String, home: URL, limit: Int = 120) -> String? {
        let first = raw.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty }
        guard var line = first else { return nil }
        let path = home.standardizedFileURL.path
        if path.count > 1 { line = line.replacingOccurrences(of: path, with: "~") }
        line = line.trimmingCharacters(in: .whitespaces)
        guard !line.isEmpty else { return nil }
        if line.count > limit { line = String(line.prefix(limit - 1)) + "\u{2026}" }
        return line
    }
}

extension AppModel {
    /// A page with nothing to filter and no tool or repository page open drops a query nobody can see; a page
    /// opened over a table (a tool's, a repository item's) keeps it for Back.
    public func dropSearchWithoutTable() {
        if !showsSearch, detail == nil, catalogDetail == nil, searchActive { setSearchQuery("") }
    }
}
