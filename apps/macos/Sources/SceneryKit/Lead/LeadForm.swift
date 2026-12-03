import Foundation

/// Totals only: no names, paths or ids.
public struct ScanSummary: Codable, Equatable {
    public let skills: Int
    public let mcpServers: Int
    public let plugins: Int
    public let clients: Int

    public init(skills: Int, mcpServers: Int, plugins: Int, clients: Int) {
        self.skills = skills
        self.mcpServers = mcpServers
        self.plugins = plugins
        self.clients = clients
    }

    public init(_ counts: Counts) {
        self.init(skills: counts.skills, mcpServers: counts.mcpServers, plugins: counts.plugins, clients: counts.clients)
    }

    enum CodingKeys: String, CodingKey {
        case skills, plugins, clients
        case mcpServers = "mcp_servers"
    }
}

/// The body of `POST /leads`: the form fields and the totals, nothing else.
public struct LeadPayload: Codable, Equatable {
    public let name: String
    public let email: String
    public let company: String?
    public let role: String?
    public let demoRequested: Bool
    public let source: String
    public let scanSummary: ScanSummary?
    public let appVersion: String

    public init(name: String, email: String, company: String?, role: String?, demoRequested: Bool,
                source: String = "mac_app", scanSummary: ScanSummary?, appVersion: String) {
        self.name = name
        self.email = email
        self.company = company
        self.role = role
        self.demoRequested = demoRequested
        self.source = source
        self.scanSummary = scanSummary
        self.appVersion = appVersion
    }

    enum CodingKeys: String, CodingKey {
        case name, email, company, role, source
        case demoRequested = "demo_requested"
        case scanSummary = "scan_summary"
        case appVersion = "app_version"
    }
}

public struct LeadForm: Equatable {
    public var name = ""
    public var email = ""
    public var company = ""
    public var role = ""
    public var demoRequested: Bool
    /// Off by default; only the report uses it, never the lead.
    public var includeMachineName = false

    static let textLimit = 200
    static let emailLimit = 254

    public init(demoRequested: Bool) {
        self.demoRequested = demoRequested
    }

    /// Plain-text reasons the form cannot be sent yet.
    public var errors: [String] {
        var out: [String] = []
        if cleaned(name).isEmpty { out.append(Copy.text(.leadErrorName)) }
        if !Self.looksLikeEmail(trimmed(email)) { out.append(Copy.text(.leadErrorEmail)) }
        return out
    }

    public func payload(summary: ScanSummary?, appVersion: String) -> LeadPayload {
        func optional(_ s: String) -> String? {
            let t = Self.cap(cleaned(s), Self.textLimit)
            return t.isEmpty ? nil : t
        }
        return LeadPayload(
            name: Self.cap(cleaned(name), Self.textLimit),
            email: Self.cap(trimmed(email), Self.emailLimit),
            company: optional(company), role: optional(role), demoRequested: demoRequested,
            source: "mac_app", scanSummary: summary, appVersion: appVersion)
    }

    private func trimmed(_ s: String) -> String { s.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// Control, format (zero-width, bidi) and line-break scalars become spaces, then trimmed.
    private func cleaned(_ s: String) -> String {
        var out = String.UnicodeScalarView()
        for u in s.unicodeScalars {
            let bad = u.properties.generalCategory == .control || u.properties.generalCategory == .format
                || u.properties.generalCategory == .lineSeparator || u.properties.generalCategory == .paragraphSeparator
            out.append(bad ? " " : u)
        }
        return String(out).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The limits are the backend's, which counts code points.
    static func cap(_ s: String, _ limit: Int) -> String {
        var scalars = String.UnicodeScalarView()
        for u in s.unicodeScalars.prefix(limit) { scalars.append(u) }
        return String(scalars)
    }

    private static let emailPattern = try! NSRegularExpression(
        pattern: #"^[^@\s<>,;"']+@[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?\.[A-Za-z]{2,}$"#)

    static func looksLikeEmail(_ s: String) -> Bool {
        s.unicodeScalars.count <= emailLimit
            && emailPattern.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) != nil
    }
}

public enum LeadSendResult: Equatable { case sent, rejected, retryLater }

public protocol LeadSending: Sendable {
    func send(_ p: LeadPayload) async -> LeadSendResult
}

/// Where the report goes: the Save panel in the app, a fake in tests.
public protocol ReportDestination: AnyObject {
    /// The file the user picked, or nil when they cancelled.
    @MainActor func chooseURL(defaultName: String) async -> URL?
}
