import AppKit
import SwiftUI
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// A table page with a notice above it (All tools, Action needed, the Archive free and Teams) hosted the way the
/// snapshot tool hosts the window (1100 x 680, SidebarList + page in one NSHostingView): the layout is right (the
/// table has height, the sidebar has rows, the notice sits above the table) and the page DRAWS (the sidebar and the
/// rows have ink). Regression for the blank render: on macOS 26 a scroll view with a vertical scroller and a header
/// got a scroll pocket, and with SwiftUI content beside it `cacheDisplay` drew only the header.
@MainActor
@Suite(.serialized)
struct PageLayoutTests {
    private let size = CGSize(width: 1100, height: 680)

    private func freeModel(_ folder: AppFolder) async throws -> AppModel {
        let f = try FakeRunnerClient(inventory: "inventory-managed.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         presentations: steadyCoordinator())
        await m.start()
        await m.scan()
        return m
    }

    private func teamsModel(_ folder: AppFolder) async throws -> AppModel {
        _ = try ScanStore(folder: folder).save(InventorySnapshot(
            inventory: try Fixtures.inventory("inventory-teams.json"), raw: try Fixtures.data("inventory-teams.json")))
        let f = try FakeRunnerClient(inventory: "inventory-teams.json")
        f.archiveResult = .success(try Fixtures.archive("local-archive.json"))
        let h = try FakeHandoverClient(status: .success(try Fixtures.status("status-user-agent-signed-in.json")))
        let m = AppModel(runner: f, scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         handover: h, bundleURL: URL(fileURLWithPath: "/Applications/Scenery.app"),
                         home: URL(fileURLWithPath: "/Users/ada"), presentations: steadyCoordinator())
        await m.start()
        return m
    }

    private func all(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(all) }

    private struct Hosted {
        let window: NSWindow
        let hosting: NSHostingView<AnyView>
    }

    private func host(_ model: AppModel) async -> Hosted {
        SnapshotRenderer.isDrawing = true  // what the snapshot tool sets: the table drops its scroll pocket
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.titled], backing: .buffered,
                              defer: false)
        window.isReleasedWhenClosed = false
        let hosting = NSHostingView(rootView: AnyView(ShellPreview(model: model).frame(width: size.width, height: size.height)))
        hosting.appearance = NSAppearance(named: .aqua)
        hosting.frame = NSRect(origin: .zero, size: size)
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        try? await Task.sleep(nanoseconds: 300_000_000)
        hosting.layoutSubtreeIfNeeded()
        return Hosted(window: window, hosting: hosting)
    }

    /// Opaque pixels that are not near white (a blank render is transparent) inside `rect` (view coordinates, flipped like the hosting view).
    private func ink(_ view: NSView, _ rect: NSRect) -> Int {
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return -1 }
        view.cacheDisplay(in: view.bounds, to: rep)
        let scale = CGFloat(rep.pixelsWide) / view.bounds.width
        var n = 0
        for y in stride(from: Int(rect.minY * scale), to: min(Int(rect.maxY * scale), rep.pixelsHigh), by: 1) {
            for x in stride(from: Int(rect.minX * scale), to: min(Int(rect.maxX * scale), rep.pixelsWide), by: 1) {
                if let c = rep.colorAt(x: x, y: y), c.alphaComponent > 0.5, c.redComponent < 0.8 || c.greenComponent < 0.8 { n += 1 }
            }
        }
        return n
    }

    /// The colour of the point `(x, y)` (view coordinates) after drawing.
    private func pixel(_ view: NSView, x: CGFloat, y: CGFloat) -> NSColor? {
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return nil }
        view.cacheDisplay(in: view.bounds, to: rep)
        let scale = CGFloat(rep.pixelsWide) / view.bounds.width
        return rep.colorAt(x: Int(x * scale), y: Int(y * scale))
    }

    /// Lays the page out and checks it, then draws it and checks the sidebar and the rows have ink.
    private func check(_ model: AppModel, noticeHeight: CGFloat = 20, sourceLocation: SourceLocation = #_sourceLocation) async {
        let hosted = await host(model)
        defer { hosted.window.contentView = nil; SnapshotRenderer.isDrawing = false }
        let views = all(hosted.hosting)
        let sidebar = views.compactMap { $0 as? SidebarNSTableView }.first
        let table = views.compactMap { $0 as? ToolNSTableView }.first
        #expect(sidebar != nil && (sidebar?.numberOfRows ?? 0) > 0, "the sidebar has rows", sourceLocation: sourceLocation)
        guard let table, let scroll = table.enclosingScrollView else {
            Issue.record("no tool table on the page", sourceLocation: sourceLocation); return
        }
        let host = scroll.superview ?? scroll
        let frame = hosted.hosting.convert(host.bounds, from: host)
        #expect(frame.height > 300, "the table has height: \(frame)", sourceLocation: sourceLocation)
        #expect(table.numberOfRows > 0, "the table has rows", sourceLocation: sourceLocation)
        #expect(frame.minY >= noticeHeight, "the notice sits above the table: table starts at \(frame.minY)",
                sourceLocation: sourceLocation)
        #expect(!all(scroll).contains { NSStringFromClass(type(of: $0)) == "NSScrollPocket" },
                "no scroll pocket on the table", sourceLocation: sourceLocation)
        let sidebarInk = ink(hosted.hosting, NSRect(x: 0, y: 0, width: 240, height: 300))
        let rowsInk = ink(hosted.hosting, NSRect(x: frame.minX, y: frame.minY + 30, width: frame.width, height: 120))
        let noticeInk = ink(hosted.hosting, NSRect(x: frame.minX, y: 0, width: frame.width, height: frame.minY - 1))
        #expect(sidebarInk > 200, "the sidebar draws (ink \(sidebarInk))", sourceLocation: sourceLocation)
        #expect(rowsInk > 50, "the rows draw (ink \(rowsInk))", sourceLocation: sourceLocation)
        #expect(noticeInk > 50, "the notice draws (ink \(noticeInk))", sourceLocation: sourceLocation)
        // The notice does not touch the top edge: page-colour above it, its own fill a little lower.
        let x = frame.minX + frame.width * 0.6
        let top = pixel(hosted.hosting, x: x, y: 3)
        let inside = pixel(hosted.hosting, x: x, y: NoticeBlock<EmptyView>.topInset + 6)
        #expect((top?.redComponent ?? 0) > 0.97, "clear space above the notice: \(String(describing: top))",
                sourceLocation: sourceLocation)
        #expect((inside?.redComponent ?? 1) < 0.97, "the notice starts about \(NoticeBlock<EmptyView>.topInset) pt down: \(String(describing: inside))",
                sourceLocation: sourceLocation)
    }

    @Test func freeArchiveWithANoticeDraws() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await freeModel(folder)
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        m.addBackNotice = "Added notes back. It is in All tools again."
        await check(m)
    }

    @Test func teamsArchiveWithItsPortalLineDraws() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await teamsModel(folder)
        m.closeStatus()
        m.selectSidebar(.category(.archive))
        await m.archiveTask?.value
        #expect(m.archivePortalLineVisible)
        await check(m)
    }

    @Test func allToolsWithANoticeDraws() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await freeModel(folder)
        m.selectSidebar(.category(.all))
        m.actionMessage = "Something the runner said about the last run."
        await check(m)
    }

    @Test func actionNeededWithANoticeDraws() async throws {
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = try await freeModel(folder)
        m.selectSidebar(.category(.needsYou))
        m.actionMessage = "Something the runner said about the last run."
        await check(m)
    }

    /// The smallest page that went blank: a SwiftUI notice above the tool table in one hosting view, drawn the way
    /// the snapshot tool draws (`cacheDisplay`). Without the fix only the header had ink: no notice, no rows.
    @Test func aNoticeAboveTheToolTableDoesNotBlankTheRows() async {
        final class Box { var selection: Set<String> = []; var sort: TableSort = ("name", true) }
        let box = Box()
        let selection = Binding<Set<String>>(get: { box.selection }, set: { box.selection = $0 })
        let sort = Binding<TableSort>(get: { box.sort }, set: { box.sort = $0 })
        let rows = (0..<3).map { i in
            ToolTableRow(id: "r\(i)", cells: ["name": .name("tool \(i)", symbol: "sparkles")], accessibilityLabel: "t",
                         moreLabel: "m", name: "tool \(i)")
        }
        SnapshotRenderer.isDrawing = true
        defer { SnapshotRenderer.isDrawing = false }
        let root = AnyView(VStack(alignment: .leading, spacing: 0) {
            Text("A notice above the table").padding(12)
            ToolTable(columns: ToolColumns.archive(), rows: rows, selection: selection, sort: sort, onOpen: { _ in },
                      onDelete: {}, menu: { _ in [] }, onPerform: { _, _ in })
        }.frame(width: 800, height: 500))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 500), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let hosting = NSHostingView(rootView: root)
        hosting.appearance = NSAppearance(named: .aqua)
        hosting.frame = NSRect(x: 0, y: 0, width: 800, height: 500)
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        try? await Task.sleep(nanoseconds: 300_000_000)
        hosting.layoutSubtreeIfNeeded()
        defer { window.contentView = nil }
        let noticeInk = ink(hosting, NSRect(x: 0, y: 0, width: 400, height: 38))
        let rowsInk = ink(hosting, NSRect(x: 0, y: 70, width: 800, height: 110))
        #expect(noticeInk > 50, "the notice draws (ink \(noticeInk))")
        #expect(rowsInk > 100, "the rows draw (ink \(rowsInk))")
    }

    /// A normal launch leaves the table's scroll view as the system makes it (no pocket removal); only the
    /// snapshot tool's drawing switch does it.
    @Test func theTableIsUntouchedOutsideSnapshotDrawing() async {
        final class Box { var selection: Set<String> = []; var sort: TableSort = ("name", true) }
        let setter = NSSelectorFromString("setAllowedPocketEdges:")
        let reference = NSScrollView()
        guard reference.responds(to: setter) else { return }  // an older system has nothing to leave alone
        for drawing in [false, true] {
            SnapshotRenderer.isDrawing = drawing
            defer { SnapshotRenderer.isDrawing = false }
            let box = Box()
            let view = ToolTable(columns: ToolColumns.archive(), rows: [],
                                 selection: Binding(get: { box.selection }, set: { box.selection = $0 }),
                                 sort: Binding(get: { box.sort }, set: { box.sort = $0 }), onOpen: { _ in },
                                 onDelete: {}, menu: { _ in [] }, onPerform: { _, _ in })
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 200), styleMask: [.titled],
                                  backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            let hosting = NSHostingView(rootView: view.frame(width: 400, height: 200))
            window.contentView = hosting
            hosting.layoutSubtreeIfNeeded()
            defer { window.contentView = nil }
            guard let scroll = all(hosting).compactMap({ $0 as? NSScrollView }).first else {
                Issue.record("no scroll view"); continue
            }
            let edges = scroll.value(forKey: "allowedPocketEdges") as? Int
            let normal = reference.value(forKey: "allowedPocketEdges") as? Int
            if drawing { #expect(edges == 0) } else { #expect(edges == normal, "left as the system makes it: \(String(describing: edges))") }
        }
    }
}
