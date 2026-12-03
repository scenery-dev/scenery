import Foundation

/// The only code in the app that uses the network: `POST <registry>/leads`
/// after the user submits the form, and its retry on a later launch.
public struct LeadClient: LeadSending {
    private let endpoint: URL
    private let session: URLSession
    private let timeout: TimeInterval

    public init(registry: URL, session: URLSession = .shared, timeout: TimeInterval = 10) {
        self.endpoint = registry.appendingPathComponent("leads")
        self.session = session
        self.timeout = timeout
    }

    public func send(_ p: LeadPayload) async -> LeadSendResult {
        guard let body = try? JSONEncoder().encode(p) else { return .rejected }
        var request = URLRequest(url: endpoint, timeoutInterval: timeout)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = body
        do {
            let (_, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse else { return .retryLater }
            switch http.statusCode {
            case 200..<300: return .sent
            case 400, 422: return .rejected
            default: return .retryLater
            }
        } catch {
            return .retryLater
        }
    }
}
