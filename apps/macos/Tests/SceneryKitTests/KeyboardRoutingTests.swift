import AppKit
import Testing
@testable import SceneryApp
@testable import SceneryKit

/// Where Select All goes and who may take the keyboard: the pure rules, and the sidebar and table wired to them.
@MainActor
struct KeyboardRoutingTests {
    @Test func select_all_goes_to_the_page_table_unless_text_is_being_edited() {
        for holder in [FocusHolder.window, .toolTable, .sidebar(clicked: false), .sidebar(clicked: true), .otherList] {
            #expect(KeyboardRouting.selectAll(holder: holder, pageTableShowing: true) == .pageTable, "\(holder)")
            #expect(KeyboardRouting.selectAll(holder: holder, pageTableShowing: false) == .responderChain, "\(holder)")
        }
        #expect(KeyboardRouting.selectAll(holder: .textInput, pageTableShowing: true) == .responderChain)
    }

    @Test func a_new_table_takes_the_keyboard_from_a_click_but_not_from_arrows_or_typing() {
        #expect(KeyboardRouting.tableMayTakeKeyboard(from: .window))
        #expect(KeyboardRouting.tableMayTakeKeyboard(from: .toolTable))
        #expect(KeyboardRouting.tableMayTakeKeyboard(from: .sidebar(clicked: true)))
        #expect(!KeyboardRouting.tableMayTakeKeyboard(from: .sidebar(clicked: false)))
        #expect(!KeyboardRouting.tableMayTakeKeyboard(from: .textInput))
        #expect(!KeyboardRouting.tableMayTakeKeyboard(from: .otherList))
    }

    @Test func responders_map_to_holders() {
        #expect(ToolNSTableView.holder(of: ToolNSTableView()) == .toolTable)
        #expect(ToolNSTableView.holder(of: NSTextView()) == .textInput)
        #expect(ToolNSTableView.holder(of: NSOutlineView()) == .otherList)
        let sidebar = SidebarNSTableView()
        #expect(ToolNSTableView.holder(of: sidebar) == .sidebar(clicked: false))
        sidebar.handsKeyboardToPage = true
        #expect(ToolNSTableView.holder(of: sidebar) == .sidebar(clicked: true))
        #expect(ToolNSTableView.holder(of: nil) == .window)
    }

    private func window() -> (NSWindow, NSView, SidebarNSTableView) {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled],
                              backing: .buffered, defer: false)
        let content = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        window.contentView = content
        let sidebar = SidebarNSTableView()
        content.addSubview(sidebar)
        window.makeFirstResponder(sidebar)
        return (window, content, sidebar)
    }

    /// After a click on a sidebar row the page's table takes the keyboard (so Tab is not needed).
    @Test func a_table_opened_by_a_sidebar_click_takes_the_keyboard() async {
        let (window, content, sidebar) = window()
        sidebar.handsKeyboardToPage = true
        let table = ToolNSTableView()
        content.addSubview(table)
        try? await Task.sleep(nanoseconds: 100_000_000)
        #expect(window.firstResponder === table)
        #expect(!sidebar.handsKeyboardToPage, "the sidebar lost the keyboard and forgot the click")
    }

    /// Arrow keys in the sidebar keep it: the keyboard stays there and a new table does not take it.
    @Test func an_arrow_key_in_the_sidebar_cancels_the_hand_over() async throws {
        let (window, content, sidebar) = window()
        sidebar.handsKeyboardToPage = true
        let down = try #require(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
            context: nil, characters: String(UnicodeScalar(NSDownArrowFunctionKey)!),
            charactersIgnoringModifiers: String(UnicodeScalar(NSDownArrowFunctionKey)!), isARepeat: false, keyCode: 125))
        sidebar.keyDown(with: down)
        #expect(!sidebar.handsKeyboardToPage)
        content.addSubview(ToolNSTableView())
        try? await Task.sleep(nanoseconds: 100_000_000)
        #expect(window.firstResponder === sidebar)
    }

    /// A text field being typed in keeps the keyboard when a table appears.
    @Test func a_table_never_takes_the_keyboard_from_text() async {
        let (window, content, _) = window()
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 100, height: 20))
        content.addSubview(field)
        window.makeFirstResponder(field)
        #expect(window.firstResponder is NSText)
        content.addSubview(ToolNSTableView())
        try? await Task.sleep(nanoseconds: 100_000_000)
        #expect(window.firstResponder is NSText)
    }
}
