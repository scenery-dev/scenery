import Foundation

/// A well-known public repository the Add repository sheet offers to link in one click.
public struct SuggestedRepository: Equatable, Identifiable {
    /// `owner/repo`.
    public let id: String
    public let description: String
}

/// The static list of suggestions. Nothing is fetched until the person clicks Add. Edit the list here.
public enum SuggestedRepositories {
    private static let all: [(id: String, description: CopyKey)] = [
        ("anthropics/skills", .suggestedAnthropicSkills),
        ("mattpocock/skills", .suggestedMattPocockSkills),
        ("vercel-labs/agent-skills", .suggestedVercelAgentSkills),
    ]

    /// The suggestions not already linked, in list order. Ids compare case-insensitively.
    public static func notLinked(linkedIds: [String]) -> [SuggestedRepository] {
        let linked = Set(linkedIds.map { $0.lowercased() })
        return all.filter { !linked.contains($0.id.lowercased()) }
            .map { SuggestedRepository(id: $0.id, description: Copy.text($0.description)) }
    }
}
