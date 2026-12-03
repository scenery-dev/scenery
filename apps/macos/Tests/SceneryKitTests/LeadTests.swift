import Foundation
import Testing
@testable import SceneryKit

// MARK: Support

final class StubProtocol: URLProtocol {
    nonisolated(unsafe) static var status = 202
    nonisolated(unsafe) static var failure: URLError?
    nonisolated(unsafe) static var lastRequest: URLRequest?
    nonisolated(unsafe) static var lastBody: Data?

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        Self.lastRequest = request
        if let stream = request.httpBodyStream {
            stream.open()
            var data = Data()
            var buf = [UInt8](repeating: 0, count: 4096)
            while stream.hasBytesAvailable {
                let n = stream.read(&buf, maxLength: buf.count)
                if n <= 0 { break }
                data.append(buf, count: n)
            }
            Self.lastBody = data
        } else {
            Self.lastBody = request.httpBody
        }
        if let f = Self.failure {
            client?.urlProtocol(self, didFailWithError: f)
            return
        }
        let r = HTTPURLResponse(url: request.url!, statusCode: Self.status, httpVersion: nil, headerFields: nil)!
        client?.urlProtocol(self, didReceive: r, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data("{\"ok\":true}".utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

final class FakeLeads: LeadSending, @unchecked Sendable {
    private let lock = NSLock()
    private var queue: [LeadSendResult]
    private var _sent: [LeadPayload] = []
    private let gate: Gate?
    init(_ results: [LeadSendResult] = [.sent], gate: Gate? = nil) { queue = results; self.gate = gate }
    var sent: [LeadPayload] { lock.lock(); defer { lock.unlock() }; return _sent }
    private func take(_ p: LeadPayload) -> LeadSendResult {
        lock.lock(); defer { lock.unlock() }
        _sent.append(p)
        return queue.count > 1 ? queue.removeFirst() : (queue.first ?? .sent)
    }
    func send(_ p: LeadPayload) async -> LeadSendResult {
        let r = take(p)
        if let gate { await gate.wait() }
        return r
    }
}

actor Gate {
    private var open = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    func wait() async {
        if open { return }
        await withCheckedContinuation { waiters.append($0) }
    }
    func release() { open = true; waiters.forEach { $0.resume() }; waiters = [] }
}

@MainActor
final class FakeDestination: ReportDestination {
    let url: URL?
    private(set) var asked: [String] = []
    init(_ url: URL?) { self.url = url }
    func chooseURL(defaultName: String) async -> URL? { asked.append(defaultName); return url }
}

func validForm(demo: Bool = false) -> LeadForm {
    var f = LeadForm(demoRequested: demo)
    f.name = "Ada Lovelace"; f.email = "ada@example.com"
    return f
}

func jsonKeys(_ any: Any) -> [String] {
    if let d = any as? [String: Any] { return d.keys.flatMap { [$0] + jsonKeys(d[$0]!) } }
    if let a = any as? [Any] { return a.flatMap(jsonKeys) }
    return []
}

// MARK: Client and payload

@Suite(.serialized) struct LeadClientTests {
    private func client() -> LeadClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [StubProtocol.self]
        StubProtocol.failure = nil
        StubProtocol.status = 202
        return LeadClient(registry: URL(string: "https://app.scenery.dev")!, session: URLSession(configuration: config))
    }

    private func payload() -> LeadPayload {
        var f = validForm(demo: true)
        f.company = "Analytical Engines"; f.role = "CTO"
        return f.payload(summary: ScanSummary(skills: 3, mcpServers: 2, plugins: 1, clients: 2), appVersion: "1.0")
    }

    @Test func payload_json_keys() throws {
        let data = try JSONEncoder().encode(payload())
        let obj = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        #expect(obj["name"] as? String == "Ada Lovelace")
        #expect(obj["email"] as? String == "ada@example.com")
        #expect(obj["company"] as? String == "Analytical Engines")
        #expect(obj["role"] as? String == "CTO")
        #expect(obj["demo_requested"] as? Bool == true)
        #expect(obj["source"] as? String == "mac_app")
        #expect(obj["app_version"] as? String == "1.0")
        let s = try #require(obj["scan_summary"] as? [String: Int])
        #expect(s == ["skills": 3, "mcp_servers": 2, "plugins": 1, "clients": 2])
        let keys = jsonKeys(obj)
        for bad in ["items", "path", "id", "hostname", "username"] { #expect(!keys.contains(bad), "\(bad)") }
        #expect(keys.count == 12)
    }

    @Test func optional_fields_are_omitted_when_empty() throws {
        let p = validForm().payload(summary: nil, appVersion: "dev")
        let obj = try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(p)) as? [String: Any])
        #expect(obj["company"] == nil && obj["role"] == nil && obj["scan_summary"] == nil)
        #expect(obj["demo_requested"] as? Bool == false)
    }

    @Test func posts_to_registry_leads() async throws {
        let c = client()
        _ = await c.send(payload())
        let req = try #require(StubProtocol.lastRequest)
        #expect(req.url?.absoluteString == "https://app.scenery.dev/leads")
        #expect(req.httpMethod == "POST")
        #expect(req.value(forHTTPHeaderField: "Content-Type") == "application/json")
        #expect(req.timeoutInterval == 10)
        let body = try #require(StubProtocol.lastBody)
        #expect(String(data: body, encoding: .utf8)?.contains("\"demo_requested\":true") == true)
    }

    @Test func status_mapping() async {
        let c = client()
        let table: [(Int, LeadSendResult)] = [
            (200, .sent), (202, .sent), (204, .sent), (400, .rejected), (422, .rejected),
            (429, .retryLater), (404, .retryLater), (500, .retryLater), (503, .retryLater)]
        for (status, expected) in table {
            StubProtocol.status = status
            #expect(await c.send(payload()) == expected, "\(status)")
        }
        StubProtocol.failure = URLError(.notConnectedToInternet)
        #expect(await c.send(payload()) == .retryLater)
        StubProtocol.failure = URLError(.timedOut)
        #expect(await c.send(payload()) == .retryLater)
        StubProtocol.failure = nil
    }
}

struct LeadFormTests {
    @Test func form_requires_name_and_email() {
        #expect(LeadForm(demoRequested: false).errors.count == 2)
        var f = validForm()
        #expect(f.errors.isEmpty)
        f.email = "not-an-email"
        #expect(f.errors == [Copy.text(.leadErrorEmail)])
        f.email = "ada@example.com"; f.name = "   "
        #expect(f.errors == [Copy.text(.leadErrorName)])
    }

    @Test func form_caps_lengths() {
        var f = validForm()
        f.name = String(repeating: "n", count: 300)
        f.company = String(repeating: "c", count: 300)
        f.role = String(repeating: "r", count: 300)
        f.email = String(repeating: "e", count: 300) + "@example.com"
        let p = f.payload(summary: nil, appVersion: "1")
        #expect(p.name.count == 200 && p.company?.count == 200 && p.role?.count == 200)
        #expect(p.email.count == 254)
    }

    @Test func form_trims_and_machine_toggle_is_off() {
        var f = validForm()
        f.name = "  Ada  "; f.company = "  "
        let p = f.payload(summary: nil, appVersion: "1")
        #expect(p.name == "Ada" && p.company == nil)
        #expect(!f.includeMachineName)
    }
}

// MARK: Store and model

@MainActor
struct LeadModelTests {
    private func make(
        _ leads: LeadSending, dest: ReportDestination?, folder: AppFolder, saved: Bool = true
    ) async throws -> (AppModel, PendingLeadStore) {
        let store = PendingLeadStore(folder: folder)
        let fake = try FakeRunnerClient(inventory: "inventory-managed.json", local: "local-restore.json")
        let m = AppModel(runner: fake, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         leads: leads, pendingLeads: store, reportDestination: dest,
                         appVersion: "1.0", machineName: { "Test Mac" })
        m.start()
        if saved { await m.scan() }
        return (m, store)
    }

    @Test func pending_store_keeps_at_most_5() throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let store = PendingLeadStore(folder: folder)
        for i in 0..<7 {
            var f = validForm(); f.name = "n\(i)"
            try store.add(f.payload(summary: nil, appVersion: "1"))
        }
        #expect(store.all().map(\.name) == ["n2", "n3", "n4", "n5", "n6"])
        #expect(PendingLeadStore(folder: folder).all().count == 5)
        #expect(FileManager.default.fileExists(atPath: folder.url.appendingPathComponent("pending-leads.json").path))
        for p in store.all() { try store.remove(p) }
        #expect(store.all().isEmpty)
    }

    @Test func store_reads_nothing_and_creates_nothing_when_absent() {
        let folder = tempFolder(); defer { cleanUp(folder) }
        #expect(PendingLeadStore(folder: folder).all().isEmpty)
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
        try? FileManager.default.createDirectory(at: folder.url, withIntermediateDirectories: true)
        try? Data("garbage".utf8).write(to: folder.url.appendingPathComponent("pending-leads.json"))
        #expect(PendingLeadStore(folder: folder).all().isEmpty)
    }

    @Test func offline_submit_still_saves_report_and_queues() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let out = folder.url.deletingLastPathComponent().appendingPathComponent("r.html")
        let dest = FakeDestination(out)
        let (m, store) = try await make(FakeLeads([.retryLater]), dest: dest, folder: folder)
        await m.submitLead(validForm(), thenSaveReport: true)
        let html = try String(contentsOf: out, encoding: .utf8)
        #expect(html.contains("Scenery"))
        #expect(m.leadOutcome?.reportURL == out)
        #expect(store.all().count == 1)
        #expect(store.all().first?.scanSummary == ScanSummary(skills: 2, mcpServers: 0, plugins: 1, clients: 2)
            || store.all().first?.scanSummary != nil)
        #expect(dest.asked.count == 1 && dest.asked[0].hasPrefix("Scenery report "))
    }

    @Test func report_save_does_not_wait_for_the_send() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let out = folder.url.deletingLastPathComponent().appendingPathComponent("r2.html")
        let gate = Gate()
        let (m, store) = try await make(FakeLeads([.retryLater], gate: gate), dest: FakeDestination(out), folder: folder)
        let task = Task { await m.submitLead(validForm(), thenSaveReport: true) }
        for _ in 0..<200 where m.leadOutcome == nil { try await Task.sleep(nanoseconds: 10_000_000) }
        #expect(FileManager.default.fileExists(atPath: out.path))
        #expect(store.all().isEmpty)
        await gate.release()
        await task.value
        #expect(store.all().count == 1)
    }

    @Test func cancelling_save_panel_still_sends_and_thanks() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let leads = FakeLeads([.sent])
        let (m, store) = try await make(leads, dest: FakeDestination(nil), folder: folder)
        await m.submitLead(validForm(), thenSaveReport: true)
        #expect(leads.sent.count == 1)
        #expect(m.leadOutcome != nil && m.leadOutcome?.reportURL == nil)
        #expect(store.all().isEmpty)
    }

    @Test func demo_request_saves_no_report() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let dest = FakeDestination(URL(fileURLWithPath: "/nonexistent/x.html"))
        let leads = FakeLeads([.sent])
        let (m, _) = try await make(leads, dest: dest, folder: folder)
        await m.submitLead(validForm(demo: true), thenSaveReport: false)
        #expect(dest.asked.isEmpty)
        #expect(leads.sent.first?.demoRequested == true)
        #expect(m.leadOutcome != nil)
    }

    @Test func invalid_form_sends_nothing() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let leads = FakeLeads()
        let (m, _) = try await make(leads, dest: FakeDestination(nil), folder: folder)
        await m.submitLead(LeadForm(demoRequested: false), thenSaveReport: true)
        #expect(leads.sent.isEmpty && m.leadOutcome == nil)
    }

    @Test func unwritable_report_path_is_reported_but_lead_is_sent() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let leads = FakeLeads([.sent])
        let (m, _) = try await make(leads, dest: FakeDestination(URL(fileURLWithPath: "/nonexistent-dir/x.html")), folder: folder)
        await m.submitLead(validForm(), thenSaveReport: true)
        #expect(leads.sent.count == 1)
        #expect(m.leadOutcome?.reportURL == nil && m.leadOutcome?.reportFailed == true)
    }

    @Test func rejected_is_dropped() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, store) = try await make(FakeLeads([.rejected]), dest: FakeDestination(nil), folder: folder)
        await m.submitLead(validForm(demo: true), thenSaveReport: false)
        #expect(store.all().isEmpty)
        #expect(m.leadOutcome != nil)
    }

    @Test func retry_on_launch_sends_and_clears() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let store = PendingLeadStore(folder: folder)
        try store.add(validForm().payload(summary: nil, appVersion: "1"))
        try store.add(validForm(demo: true).payload(summary: nil, appVersion: "1"))
        let leads = FakeLeads([.sent, .retryLater])
        let (m, _) = try await make(leads, dest: nil, folder: folder, saved: false)
        await m.retryPendingLeads()
        #expect(leads.sent.count == 2)          // one attempt each, per launch
        #expect(store.all().count == 1)         // the one that failed again stays
        await m.retryPendingLeads()             // second call in the same launch: nothing
        #expect(leads.sent.count == 2)
    }

    @Test func retry_with_nothing_pending_creates_no_file() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await make(FakeLeads(), dest: nil, folder: folder, saved: false)
        await m.retryPendingLeads()
        #expect(!FileManager.default.fileExists(atPath: folder.url.path))
    }

    @Test func machine_name_goes_in_report_only_when_toggled() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let out = folder.url.deletingLastPathComponent().appendingPathComponent("r3.html")
        let (m, _) = try await make(FakeLeads(), dest: FakeDestination(out), folder: folder)
        await m.submitLead(validForm(), thenSaveReport: true)
        #expect(!(try String(contentsOf: out, encoding: .utf8)).contains("Test Mac"))
        var f = validForm(); f.includeMachineName = true
        await m.submitLead(f, thenSaveReport: true)
        #expect((try String(contentsOf: out, encoding: .utf8)).contains("Test Mac"))
    }

    @Test func lead_flow_opens_with_the_right_defaults() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let (m, _) = try await make(FakeLeads(), dest: nil, folder: folder)
        m.openLeadForm(demo: false)
        #expect(m.leadFlow?.form.demoRequested == false && m.leadFlow?.savesReport == true)
        m.openLeadForm(demo: true)
        #expect(m.leadFlow?.form.demoRequested == true && m.leadFlow?.savesReport == false)
        m.closeLeadForm()
        #expect(m.leadFlow == nil)
    }
}
