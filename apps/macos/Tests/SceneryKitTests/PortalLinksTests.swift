import Foundation
import Testing
@testable import SceneryKit

struct PortalLinksTests {
    private let registry = URL(string: "https://app.scenery.dev")!

    private func item(_ kind: ItemKind, skillId: String? = nil, state: SyncState = .synced) -> InventoryItem {
        let base = makeItem(kind: kind, name: "thing")
        return InventoryItem(id: base.id, kind: base.kind, client: base.client, name: base.name, path: base.path,
                             contentHash: nil, state: base.state, enabled: nil, marketplace: nil, protected: false,
                             paidOnly: false, check: base.check,
                             sync: ItemSync(state: state, skillId: skillId, own: true))
    }

    @Test func skill_with_id_links_to_its_page() {
        let url = PortalLinks.url(for: item(.skill, skillId: "sk-mine"), registry: registry)
        #expect(url.absoluteString == "https://app.scenery.dev/portal/browse/sk-mine")
    }

    @Test func skill_without_id_links_to_my_skills() {
        let url = PortalLinks.url(for: item(.skill), registry: registry)
        #expect(url.absoluteString == "https://app.scenery.dev/portal/skills/mine?source=imported")
    }

    @Test func mcp_and_plugin_link_to_their_imported_pages() {
        #expect(PortalLinks.url(for: item(.mcp), registry: registry).absoluteString
            == "https://app.scenery.dev/portal/mcp/imported")
        #expect(PortalLinks.url(for: item(.plugin), registry: registry).absoluteString
            == "https://app.scenery.dev/portal/imported")
    }

    @Test func fixed_pages() {
        #expect(PortalLinks.home(registry: registry).absoluteString == "https://app.scenery.dev/portal/home")
        #expect(PortalLinks.catalog(registry: registry).absoluteString == "https://app.scenery.dev/portal/skills")
        #expect(PortalLinks.requestMcp(registry: registry).absoluteString == "https://app.scenery.dev/portal/mcp/submit")
        #expect(PortalLinks.shareSkills(registry: registry).absoluteString
            == "https://app.scenery.dev/portal/skills/mine?source=imported")
    }

    @Test func registry_from_status_is_validated() {
        #expect(PortalLinks.registry(from: "https://dev.scenery.dev").host == "dev.scenery.dev")
        #expect(PortalLinks.registry(from: "https://dev.scenery.dev/").absoluteString == "https://dev.scenery.dev")
        #expect(PortalLinks.registry(from: "https://evil.example.com") == AppConfig.defaultRegistry)
        #expect(PortalLinks.registry(from: "http://dev.scenery.dev") == AppConfig.defaultRegistry)
        #expect(PortalLinks.registry(from: "https://scenery.dev.evil.com") == AppConfig.defaultRegistry)
        #expect(PortalLinks.registry(from: nil) == AppConfig.defaultRegistry)
        let dev = URL(string: "https://dev.scenery.dev")!
        #expect(PortalLinks.home(registry: dev).absoluteString == "https://dev.scenery.dev/portal/home")
    }

    @Test func a_skill_id_cannot_change_the_path() {
        for hostile in ["../../admin", "a/b", "a?x=1", "a#frag", "..", ".", "a/../b", "%2e%2e", "x y", "a\\b", ""] {
            let url = PortalLinks.url(for: item(.skill, skillId: hostile), registry: registry)
            let parts = URLComponents(url: url, resolvingAgainstBaseURL: false)
            #expect(parts?.host == "app.scenery.dev", "\(hostile)")
            #expect(parts?.fragment == nil, "\(hostile)")
            // Whatever the id holds, the path is /portal/browse/<one segment> or the fallback page.
            let path = parts?.percentEncodedPath ?? ""
            let tail = path.hasPrefix("/portal/browse/") ? String(path.dropFirst("/portal/browse/".count)) : nil
            if let tail {
                #expect(!tail.contains("/") && !tail.contains("?") && !tail.contains("#"), "\(hostile)")
                #expect(tail != ".." && tail != "." && !tail.isEmpty, "\(hostile)")
            } else {
                #expect(path == "/portal/skills/mine", "\(hostile)")
            }
            let query = parts?.percentEncodedQuery
            #expect(query == nil || query == "source=imported", "\(hostile)")
        }
        let slash = PortalLinks.url(for: item(.skill, skillId: "a/b?c#d"), registry: registry)
        #expect(slash.absoluteString == "https://app.scenery.dev/portal/browse/a%2Fb%3Fc%23d")
    }
}
