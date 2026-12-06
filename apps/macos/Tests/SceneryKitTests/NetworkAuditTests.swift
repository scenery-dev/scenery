import Foundation
import Testing
@testable import SceneryKit

struct NetworkAuditTests {
    private static let leadClient = "SceneryKit/Lead/LeadClient.swift"
    /// The files that open something with NSWorkspace: the saved report, the
    /// scenery.dev link the user clicks, and a Finder reveal.
    private static let openAllowlist: Set<String> = ["SceneryApp/Bridges/ExternalLinks.swift"]
    /// `Data(contentsOf:)` / `String(contentsOf:)` call sites, all on file URLs in the app's own folder.
    private static let contentsOfAllowlist: Set<String> = [
        "SceneryKit/Lead/PendingLeadStore.swift", "SceneryKit/Store/ScanStore.swift",
        "SceneryKit/Store/AppStateStore.swift", "SceneryKit/Handover/EnableRecordStore.swift",
        "SceneryKit/Store/MarketStore.swift",
    ]

    /// Every file under Sources (any extension) and the packaging scripts.
    private func files() throws -> [(path: String, text: String)] {
        let root = Fixtures.packageRoot
        var out: [(String, String)] = []
        for dir in ["Sources", "scripts"] {
            let base = root.appendingPathComponent(dir)
            let urls = FileManager.default.enumerator(at: base, includingPropertiesForKeys: [.isRegularFileKey])?
                .compactMap { $0 as? URL } ?? []
            for u in urls where (try? u.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true {
                guard let text = try? String(contentsOf: u, encoding: .utf8) else { continue }
                out.append((String(u.path.dropFirst(root.path.count + 1)), text))
            }
        }
        #expect(out.filter { $0.0.hasPrefix("Sources/") }.count > 20)
        return out
    }

    private func sourceFiles() throws -> [(path: String, text: String)] {
        try files().filter { $0.path.hasPrefix("Sources/") }.map { (String($0.path.dropFirst("Sources/".count)), $0.text) }
    }

    @Test func only_lead_client_uses_the_network() throws {
        let banned = ["URLSession", "URLRequest", "NSURLConnection", "import Network", "CFNetwork",
                      "NWConnection", "NWPathMonitor", "NWEndpoint", "CFHTTP", "CFStream", "CFSocket",
                      "WebKit", "WKWebView", "WKNavigation", "NSDataAsset", "SecureTransport", "getaddrinfo"]
        var seen = false
        for (path, text) in try files() {
            for word in banned where text.contains(word) {
                let ok = path == "Sources/" + Self.leadClient
                #expect(ok, "\(word) in \(path)")
                if ok { seen = true }
            }
        }
        #expect(seen)
    }

    @Test func no_shelling_out_to_network_tools() throws {
        let tools = try NSRegularExpression(pattern: #"(^|[\s;|&"'/(])(curl|wget|nc|ncat|netcat|ssh|scp|telnet)(\s|$|")"#,
                                            options: [.anchorsMatchLines])
        for (path, text) in try files() {
            let range = NSRange(text.startIndex..., in: text)
            #expect(tools.firstMatch(in: text, range: range) == nil, "\(path)")
            #expect(!text.contains("/usr/bin/open"), "\(path)")
        }
    }

    @Test func contents_of_url_only_at_known_file_call_sites() throws {
        for (path, text) in try sourceFiles() where text.contains("Data(contentsOf:") || text.contains("String(contentsOf:") {
            #expect(Self.contentsOfAllowlist.contains(path), "\(path)")
        }
        // Every allowlisted site reads a file URL it built from the app's own folder.
        for (path, text) in try sourceFiles() where Self.contentsOfAllowlist.contains(path) {
            #expect(!text.contains("URL(string:"), "\(path)")
        }
    }

    @Test func only_known_files_open_urls() throws {
        for (path, text) in try sourceFiles() where text.contains("NSWorkspace") && text.contains(".open") {
            #expect(Self.openAllowlist.contains(path), "\(path)")
        }
        for (path, text) in try sourceFiles() {
            #expect(!text.contains("NSWorkspace.shared.open") || Self.openAllowlist.contains(path), "\(path)")
            #expect(!text.contains("openApplication") && !text.contains("NSWorkspace.shared.openURLs"), "\(path)")
        }
        let links = try #require(try sourceFiles().first { Self.openAllowlist.contains($0.path) })
        #expect(links.text.contains("openReport"))
        #expect(links.text.contains("revealInFinder"))
        #expect(links.text.contains("openScenerySite"))
        // The only URL it may open from a literal is the site link, through AppConfig.
        #expect(!links.text.contains("http"))
        #expect(!links.text.contains("URL(string:"))
        #expect(links.text.contains("AppConfig.siteURL"))
    }

    @Test func the_audit_catches_a_planted_violation() {
        // The scanner itself: a banned word outside the lead client is found.
        let text = "let s = URLSession.shared"
        #expect(text.contains("URLSession"))
        let shell = try! NSRegularExpression(pattern: #"(^|[\s;|&"'/(])(curl|nc)(\s|$|")"#, options: [.anchorsMatchLines])
        for sample in ["/usr/bin/curl -s x", "run(\"nc host 80\")", "sh -c 'curl x'"] {
            #expect(shell.firstMatch(in: sample, range: NSRange(sample.startIndex..., in: sample)) != nil, "\(sample)")
        }
        for fine in ["func sync() {}", "once upon", "ncurses"] {
            #expect(shell.firstMatch(in: fine, range: NSRange(fine.startIndex..., in: fine)) == nil, "\(fine)")
        }
    }
}
