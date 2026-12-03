import Foundation
import Testing
@testable import SceneryKit

struct NetworkAuditTests {
    private func sources() throws -> [(path: String, text: String)] {
        let root = Fixtures.packageRoot.appendingPathComponent("Sources")
        let files = FileManager.default.enumerator(at: root, includingPropertiesForKeys: nil)?
            .compactMap { $0 as? URL }.filter { $0.pathExtension == "swift" } ?? []
        #expect(files.count > 20)
        return try files.map { f in
            (String(f.path.dropFirst(root.path.count + 1)), try String(contentsOf: f, encoding: .utf8))
        }
    }

    @Test func only_lead_client_uses_the_network() throws {
        let banned = ["URLSession", "URLRequest", "NSURLConnection", "import Network", "CFNetwork",
                      "NWConnection", "NWPathMonitor", "URLSessionWebSocketTask", "CFHTTP", "CFStream"]
        var seen = false
        for (path, text) in try sources() {
            for word in banned where text.contains(word) {
                #expect(path == "SceneryKit/Lead/LeadClient.swift", "\(word) in \(path)")
                if path == "SceneryKit/Lead/LeadClient.swift" { seen = true }
            }
        }
        #expect(seen)
    }

    @Test func only_known_files_open_urls() throws {
        for (path, text) in try sources() where text.contains("NSWorkspace.shared.open(") {
            #expect(path == "SceneryApp/Bridges/ExternalLinks.swift", "\(path)")
        }
        let links = try #require(try sources().first { $0.path == "SceneryApp/Bridges/ExternalLinks.swift" })
        #expect(links.text.contains("openReport"))
        #expect(links.text.contains("revealInFinder"))
        #expect(links.text.contains("openScenerySite"))
        // The only http(s) literal it may hold is the site link, through AppConfig.
        #expect(!links.text.contains("http"))
    }
}
