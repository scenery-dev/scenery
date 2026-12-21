import Foundation
import Testing
@testable import SceneryKit

struct ReportBuilderTests {
    private func inventory(_ items: [InventoryItem]) -> Inventory {
        Inventory(schema: 1, runnerVersion: "2.8.3", scannedAt: "2026-12-02T14:02:00Z", items: items)
    }

    private var date: Date {
        Calendar.current.date(from: DateComponents(year: 2026, month: 12, day: 2, hour: 15, minute: 30))!
    }

    private var sample: [InventoryItem] {
        [makeItem(name: "pdf-tools", state: .managed),
         makeItem(kind: .plugin, client: "cursor", name: "formatter", enabled: true),
         makeItem(kind: .mcp, client: "cursor", name: "github-mcp",
                  status: .findings, worst: .critical, findings: [makeFinding("Downloads and runs a script")])]
    }

    @Test func contains_counts_and_every_item_name() {
        let html = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: nil)
        for name in ["pdf-tools", "formatter", "github-mcp", "Claude Code", "Cursor"] {
            #expect(html.contains(name), "\(name)")
        }
        #expect(html.contains("1 skill · 1 plugin · 1 MCP server"))
        #expect(html.contains("Downloads and runs a script"))
        #expect(html.contains("2026-12-02"))
        #expect(html.contains(Copy.text(.reportMeaning)))
        #expect(Copy.text(.reportMeaning)
            == "This is what the Scenery basic check found on one Mac. It looks for dangerous commands and data exfiltration only; it does not catch prompt injection. Scenery for Teams adds the full scan, IT review and the MCP gateway.")
        #expect(html.contains("Basic check: no known indicators"))
    }

    @Test func escapes_item_names() {
        let evil = makeItem(name: "<img src=x onerror=alert(1)>")
        let html = ReportBuilder.html(inventory: inventory([evil]), generatedAt: date, machineName: "Bob's <b>Mac</b> & co")
        #expect(!html.contains("<img"))
        #expect(html.contains("&lt;img src=x onerror=alert(1)&gt;"))
        #expect(!html.contains("<b>Mac"))
        #expect(html.contains("Bob&#39;s &lt;b&gt;Mac&lt;/b&gt; &amp; co"))
        #expect(ReportBuilder.escape("&<>\"'") == "&amp;&lt;&gt;&quot;&#39;")
    }

    @Test func no_script_and_only_one_external_link() throws {
        let html = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: "Mac")
        #expect(!html.lowercased().contains("<script"))
        #expect(!html.contains("@import"))
        #expect(!html.contains("src="))
        let rx = try NSRegularExpression(pattern: #"https?:[^\s"'<>]*"#)
        let found = rx.matches(in: html, range: NSRange(html.startIndex..., in: html))
            .map { String(html[Range($0.range, in: html)!]) }
        #expect(found == ["https://scenery.dev/?ref=mac_app"])
        #expect(html.contains("Get Scenery for your team"))
        #expect(html.hasPrefix("<!doctype html>"))
    }

    @Test func machine_name_absent_by_default() {
        let none = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: nil)
        #expect(!none.contains("Adam's MacBook"))
        let named = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: "Adam's MacBook")
        #expect(named.contains("Adam&#39;s MacBook"))
    }

    @Test func default_file_name() {
        #expect(ReportBuilder.defaultFileName(date) == "Scenery report 2026-12-02.html")
    }

    @Test func never_says_safe_or_clean() throws {
        let html = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: nil)
        let banned = try NSRegularExpression(
            pattern: #"(?i)\b(safe|safely|safety|clean|secure|secured|secures|guarantee[sd]?)\b"#)
        #expect(banned.firstMatch(in: html, range: NSRange(html.startIndex..., in: html)) == nil)
    }

    @Test func rows_use_unmanaged_presentation() {
        // No action text from management: the report is a read-only view.
        let html = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: nil)
        #expect(!html.contains("Turn off"))
        #expect(!html.contains("Manage"))
    }

    @Test func escape_handles_specials_followed_by_combining_marks_and_joiners() {
        let entities = ["<": "&lt;", ">": "&gt;", "&": "&amp;", "\"": "&quot;", "'": "&#39;"]
        for (ch, entity) in entities {
            for tail in ["\u{301}", "\u{200D}"] {
                let out = ReportBuilder.escape("a" + ch + tail + "b")
                #expect(!out.unicodeScalars.contains(ch.unicodeScalars.first!) || ch == "&", "\(ch)")
                // A joiner outside an emoji sequence is shown as a code, as on screen (`VisibleText`).
                let shown = tail == "\u{200D}" ? "⟨U+200D⟩" : tail
                #expect(out.unicodeScalars.elementsEqual(("a" + entity + shown + "b").unicodeScalars), "\(ch) \(tail.unicodeScalars.first!.value)")
            }
        }
    }

    @Test func hostile_names_stay_inert() {
        let names = ["\" onmouseover=\"alert(1)", "' autofocus onfocus='x", "</script><script>alert(1)</script>",
                     "</td></tr></table><h1>x", "<\u{301}img src=x onerror=alert(1)>"]
        let html = ReportBuilder.html(inventory: inventory(names.map { makeItem(name: $0) }), generatedAt: date, machineName: names[2])
        #expect(!html.lowercased().contains("<script"))
        #expect(!html.contains("</script"))
        #expect(!html.contains("<img"))
        #expect(!html.contains("<\u{301}img"))
        #expect(!html.contains("\" onmouse"))
        #expect(!html.contains("<h1>x"))
        #expect(html.components(separatedBy: "<h1>").count == 2)
    }

    @Test func bidi_and_control_characters_are_removed() {
        let name = "pdf\u{202E}fdp\u{2066}x\u{2069}\u{202A}\u{202D}\u{0}\u{7}\u{85}\u{9F}y\nz"
        let html = ReportBuilder.html(inventory: inventory([makeItem(name: name)]), generatedAt: date, machineName: name)
        for v in [0x202A, 0x202B, 0x202C, 0x202D, 0x202E, 0x2066, 0x2067, 0x2068, 0x2069, 0, 7, 0x85, 0x9F] {
            #expect(!html.unicodeScalars.contains { $0.value == UInt32(v) }, "\(v)")
        }
        #expect(html.contains("pdf"))
        #expect(html.contains("y z"))
    }

    @Test func no_hidden_url_forms() {
        let html = ReportBuilder.html(inventory: inventory(sample), generatedAt: date, machineName: "Mac")
        #expect(!html.contains("url("))
        #expect(!html.contains("data:"))
        #expect(html.components(separatedBy: "//").count == 2)   // only the one link
        #expect(!html.contains("@import"))
        #expect(!html.contains("<link") && !html.contains("<img") && !html.contains("<iframe"))
    }
}
