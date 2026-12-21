import Foundation

/// The shareable report: one self-contained HTML file, no scripts and no
/// outside resources. Every inserted value is escaped.
public enum ReportBuilder {
    /// Protected (official, built-in, Scenery's own) items are left out, as in the app's table.
    public static func html(inventory full: Inventory, generatedAt: Date, machineName: String?) -> String {
        let inventory = ResultsSections.visible(full)
        let counts = ResultsSections.counts(inventory)
        var out = """
        <!doctype html>
        <html lang="en"><head><meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
        <title>\(escape(Copy.text(.reportTitle)))</title>
        <style>\(css)</style></head><body><main>
        <h1>\(escape(Copy.text(.reportTitle)))</h1>
        <p class="meta">\(escape(Copy.format(.reportCreated, timestamp(generatedAt))))</p>
        """
        if let machineName, !machineName.isEmpty {
            out += "\n<p class=\"meta\">\(escape(Copy.format(.reportMachine, machineName)))</p>"
        }
        out += "\n<p class=\"counts\">\(escape(ResultsModel.countsLine(counts)))</p>"
        out += "\n<p>\(escape(Copy.text(.reportMeaning)))</p>"
        // The report stays per client (one table each); the app's table is per tool.
        let byClient = Dictionary(grouping: inventory.items, by: \.client)
        let clients = byClient.keys.sorted { a, b in
            if (a == "shared") != (b == "shared") { return a == "shared" }
            let c = ResultsSections.clientTitle(a).localizedCaseInsensitiveCompare(ResultsSections.clientTitle(b))
            return c == .orderedSame ? a < b : c == .orderedAscending
        }
        if clients.isEmpty {
            out += "\n<p class=\"meta\">\(escape(Copy.text(.emptyInventory)))</p>"
        }
        for client in clients {
            out += "\n<h2>\(escape(ResultsSections.clientTitle(client)))</h2>\n<table><thead><tr>"
            for key in [CopyKey.reportColName, .reportColKind, .reportColPath, .reportColCheck, .reportColState] {
                out += "<th>\(escape(Copy.text(key)))</th>"
            }
            out += "</tr></thead><tbody>"
            for item in (byClient[client] ?? []).sorted(by: order) {
                let row = RowPresenter.make(item, managementAllowed: false)
                out += "\n<tr><td>\(escape(row.name))</td><td>\(escape(row.kindLabel))</td>"
                out += "<td class=\"mono\">\(escape(row.path))</td>"
                out += "<td class=\"\(tone(row.checkTone))\">\(escape(row.checkText))"
                for f in DetailPresenter.make(item, managementAllowed: false).findings {
                    out += "<div class=\"fix\">\(escape(f.reason)) \(escape(Copy.text(.detailHowToFix))): \(escape(f.remediation))</div>"
                }
                out += "</td><td>\(escape(row.stateText))</td></tr>"
            }
            out += "</tbody></table>"
        }
        out += "\n<p class=\"foot\"><a href=\"\(escape(AppConfig.siteURL.absoluteString))\">"
        out += "\(escape(Copy.text(.reportSiteLink)))</a></p>\n</main></body></html>\n"
        return out
    }

    public static func defaultFileName(_ date: Date) -> String {
        Copy.format(.reportFileName, format(date, "yyyy-MM-dd"))
    }

    /// `& < > " '` become entities. Works on scalars, so a special character
    /// followed by a combining mark or joiner is still escaped. Hidden characters
    /// (bidi controls, zero-width and other control or format characters) are shown
    /// as codes like ⟨U+202E⟩, as on screen (`VisibleText.escaped`); tab and newline
    /// become spaces.
    public static func escape(_ s: String) -> String {
        var out = String.UnicodeScalarView()
        for u in VisibleText.escaped(s).unicodeScalars {
            switch u.value {
            case 0x26: out.append(contentsOf: "&amp;".unicodeScalars)
            case 0x3C: out.append(contentsOf: "&lt;".unicodeScalars)
            case 0x3E: out.append(contentsOf: "&gt;".unicodeScalars)
            case 0x22: out.append(contentsOf: "&quot;".unicodeScalars)
            case 0x27: out.append(contentsOf: "&#39;".unicodeScalars)
            case 0x09, 0x0A: out.append(" ")
            default: out.append(u)
            }
        }
        return String(out)
    }

    private static func order(_ a: InventoryItem, _ b: InventoryItem) -> Bool {
        if ResultsSections.rank(a.kind) != ResultsSections.rank(b.kind) {
            return ResultsSections.rank(a.kind) < ResultsSections.rank(b.kind)
        }
        let c = a.name.localizedCaseInsensitiveCompare(b.name)
        return c == .orderedSame ? a.id < b.id : c == .orderedAscending
    }

    private static func tone(_ t: CheckTone) -> String {
        switch t {
        case .critical: return "critical"
        case .warning: return "warning"
        case .muted: return "muted"
        case .neutral: return ""
        }
    }

    private static func timestamp(_ date: Date) -> String { format(date, "yyyy-MM-dd HH:mm") }

    private static func format(_ date: Date, _ pattern: String) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = pattern
        return f.string(from: date)
    }

    private static let css = """
    body{margin:0;background:#05070c;color:#d9d4cc;font:15px/1.5 -apple-system,BlinkMacSystemFont,"Helvetica Neue",sans-serif}\
    main{max-width:960px;margin:0 auto;padding:32px 24px}\
    h1{font-weight:300;font-size:28px;color:#f4f1ec;margin:0 0 8px}\
    h2{font-weight:400;font-size:17px;color:#f4f1ec;margin:28px 0 8px}\
    .meta{color:#8a8a8a;font-size:13px;margin:2px 0}\
    .counts{font-family:ui-monospace,Menlo,monospace;color:#a9a39a}\
    table{width:100%;border-collapse:collapse;background:#0e1118;border-radius:6px;font-size:13px}\
    th,td{text-align:left;vertical-align:top;padding:8px 10px;border-bottom:1px solid rgba(255,255,255,.08)}\
    th{color:#a9a39a;font-weight:400}\
    .mono{font-family:ui-monospace,Menlo,monospace;font-size:12px;color:#a9a39a;word-break:break-all}\
    .warning{color:#f5a623}.critical{color:#ef4444}.muted{color:#8a8a8a}\
    .fix{color:#a9a39a;font-size:12px;margin-top:4px}\
    .foot{margin-top:32px}a{color:#f5a623}
    """
}
