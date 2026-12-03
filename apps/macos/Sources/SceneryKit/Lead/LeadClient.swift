import Foundation

/// Refuses every redirect: a lead goes to the registry host or nowhere.
final class RedirectRefuser: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

/// The only code in the app that uses the network: `POST <registry>/leads`
/// after the user submits the form, and its retry on a later launch.
public struct LeadClient: LeadSending {
    private let endpoint: URL?
    private let session: URLSession
    private let timeout: TimeInterval
    private let userAgent: String

    /// A session that keeps nothing: no cache, cookies or stored credentials,
    /// a generic User-Agent, a 10 s request and 20 s total timeout, and no redirects.
    public static func makeSession(appVersion: String, protocolClasses: [AnyClass]? = nil) -> URLSession {
        let c = URLSessionConfiguration.ephemeral
        c.urlCache = nil
        c.httpCookieStorage = nil
        c.urlCredentialStorage = nil
        c.httpShouldSetCookies = false
        c.httpCookieAcceptPolicy = .never
        c.requestCachePolicy = .reloadIgnoringLocalCacheData
        c.timeoutIntervalForRequest = 10
        c.timeoutIntervalForResource = 20
        c.waitsForConnectivity = false
        c.httpAdditionalHeaders = ["User-Agent": "Scenery-Mac/\(appVersion)"]
        if let protocolClasses { c.protocolClasses = protocolClasses }
        return URLSession(configuration: c, delegate: RedirectRefuser(), delegateQueue: nil)
    }

    /// `registry` must be an https URL with a host, else every send is `.rejected` and no request is made.
    public init(registry: URL, session: URLSession? = nil, appVersion: String = "dev", timeout: TimeInterval = 10) {
        if registry.scheme?.lowercased() == "https", let host = registry.host, !host.isEmpty {
            self.endpoint = registry.appendingPathComponent("leads")
        } else {
            self.endpoint = nil
        }
        self.session = session ?? Self.makeSession(appVersion: appVersion)
        self.timeout = timeout
        self.userAgent = "Scenery-Mac/\(appVersion)"
    }

    public func send(_ p: LeadPayload) async -> LeadSendResult {
        guard let endpoint, let body = try? JSONEncoder().encode(p) else { return .rejected }
        var request = URLRequest(url: endpoint, timeoutInterval: timeout)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue(userAgent, forHTTPHeaderField: "User-Agent")
        request.httpShouldHandleCookies = false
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
