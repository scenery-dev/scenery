import Testing
@testable import SceneryKit

struct SuggestedRepositoriesTests {
    @Test func listed_in_order_with_descriptions() {
        let all = SuggestedRepositories.notLinked(linkedIds: [])
        #expect(all.map(\.id) == ["anthropics/skills", "mattpocock/skills", "vercel-labs/agent-skills"])
        #expect(all.map(\.description) == ["Anthropic's example skills",
                                           "Matt Pocock's skills for everyday engineering",
                                           "Vercel's agent skills"])
    }

    @Test func linked_ones_are_left_out_case_insensitively() {
        let rest = SuggestedRepositories.notLinked(linkedIds: ["Anthropics/Skills", "other/repo"])
        #expect(rest.map(\.id) == ["mattpocock/skills", "vercel-labs/agent-skills"])
    }

    @Test func all_linked_gives_empty() {
        let linked = ["anthropics/skills", "MATTPOCOCK/skills", "vercel-labs/agent-skills"]
        #expect(SuggestedRepositories.notLinked(linkedIds: linked).isEmpty)
    }
}
