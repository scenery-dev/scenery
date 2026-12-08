import Foundation
import Testing
@testable import SceneryKit

struct CopyTests {
    @Test func every_key_has_text() {
        for key in CopyKey.allCases {
            let text = Copy.text(key)
            #expect(!text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, "\(key)")
        }
    }

    @Test func welcome_strings() {
        #expect(Copy.text(.welcomeTitle) == "Take charge of the AI tools on this Mac.")
        #expect(Copy.text(.getStartedButton) == "Get started")
        // The one click is informed: it says what will happen.
        let body = Copy.text(.welcomeBody)
        for part in ["scans this Mac", "takes over managing the skills", "backed up and can be restored",
                     "fails the basic check is turned off", "MCP servers are only listed", "nothing is sent"] {
            #expect(body.contains(part), "\(part)")
        }
    }

    @Test func part_and_loss_texts_are_exact() {
        let expected: [(CopyKey, String)] = [
            (.partDelivered, "%@ %@: %@"), (.partKindCommand, "Command"), (.partKindAgent, "Agent"),
            (.partNameTaken, "%@: a file with this name is already there; Scenery leaves it as it is"),
            (.partInvalidName, "%@: its name does not fit this client"),
            (.partNoMappedTools, "%@: none of its tools exist in this client, so it is not added"),
            (.partUnreadable, "%@: could not be read"),
            (.partGeminiSyntax, "%@: it contains text Gemini CLI would run or read as a file, so it is not added"),
            (.lossSlashName, "Run it as %@"), (.lossToolLimits, "Its tool limits are not kept"),
            (.lossModel, "Its model choice is not kept"), (.lossArguments, "Text typed after its name is not passed in"),
            (.lossArgumentsPositional, "Numbered arguments ($1, $2…) are not passed in"),
            (.lossShellLines, "Shell lines are left as text"), (.lossFileRefs, "@file references are left as text"),
            (.lossClaudeVariables, "Claude Code variables are left as text: %@"),
            (.lossPluginRootSpace, "A shell line uses the plugin folder, whose path has a space"),
            (.lossToolList, "Its tool list is not kept: %@"),
            (.lossToolsDropped, "Tools this client does not have were dropped: %@"),
            (.lossToolPatterns, "Tool limits are not kept"),
            (.lossOtherSettings, "Settings this client has no place for: %@"),
            (.lossGeminiSyntax, "Text that means something special in Gemini CLI is left as it is: %@"),
            (.lossUnknown, "Something is not carried over: %@"),
            (.toolListReadOnly, "it runs read-only"), (.toolListNoShell, "it runs without the shell"),
            (.toolListEveryTool, "it can use every tool"), (.toolListBanUnreadable, "a tool ban could not be read"),
            (.lossArgumentsLeftAsText, "Text typed after its name: this client does not document it, so it is left as text"),
            (.lossToolPatternsDetail, "Tool limits are not kept: %@"), (.lossToolBanNotEnforced, "A ban is not enforced: %@"),
            (.lossToolSharedWithBan, "Removed with a banned tool it shares: %@"),
            (.lossToolEntryUnreadable, "A tool entry could not be read"),
            (.lossSlashNameBare, "It is run under a different name"), (.partWithNote, "%@ (%@)"),
            (.partsShowAll, "Show all %d"), (.partsShowFewer, "Show fewer"), (.partsShowAllFor, "Show all %d parts for %@"),
            (.pluginResultPartial, "Installed; some parts were not added"),
            (.pluginResultPartialUpdated, "Updated; some parts were not added"),
            (.partsShowFewerFor, "Show fewer parts for %@"),
            (.lossSettingsLoose, "Its settings were written in a way that had to be read loosely; check them"),
            (.lossSettingsUnreadable, "Its settings could not be read and were left out"),
            (.lossSharedSkillVisible, "Other clients that read the shared skills folder will also list it as a skill"),
            (.lossShellRuns, "Its shell lines run in this client after it asks, whatever tool limits it had"),
            (.toolListBuiltInOnly, "it can use only this client's built-in tools"),
            (.partConfigMcp, "MCP server %@: %@"), (.partConfigHook, "Hook %@: %@"),
            (.partConfigUnusable, "%@: Scenery cannot edit %@ without risking its contents, so it is not added"),
            (.partClientSettings, "%@: your settings for this client keep it from running, so it is not added"),
            (.partVariables, "%@: it uses settings this client cannot fill in, so it is not added"),
            (.partNoHookFile, "Hooks: the plugin has no hook file for this client"),
            (.partNotForThisClient, "%@: the plugin leaves it out for this client"),
            (.partRelativePath, "%@: its command uses a path inside the plugin that this client cannot find"),
            (.partConfigNameTaken, "%@: you already have one with this name; Scenery leaves it as it is"),
            (.lossHookMatcher, "It never runs for these tools, which this client does not have: %@"),
            (.planCodexHookReview, "Codex asks you to review new hooks before they run"),
            (.partDeliveredTitle, "%@ %@"), (.partKindSkill, "Skill"), (.partKindHook, "Hook"),
            (.partKindMcpServer, "MCP server"), (.partKindLsp, "Language server"), (.partKindOther, "Part"),
            (.pluginPartKindOther, "Other parts"),
            (.planFinishAddsParts, "Finish install adds its commands and agents afterwards."),
            (.pluginTurnOnNote, "Enable it to update."),
            (.catalogEnableToUpdateNote, "Enable it from the installed list to update."),
        ]
        for (key, text) in expected { #expect(Copy.text(key) == text, "\(key)") }
    }

    @Test func no_overclaiming_words() throws {
        let banned = try NSRegularExpression(
            pattern: #"(?i)\b(safe|safely|safety|clean|secure|secured|secures|guarantee[sd]?)\b"#)
        for key in CopyKey.allCases {
            let text = Copy.text(key)
            let range = NSRange(text.startIndex..., in: text)
            #expect(banned.firstMatch(in: text, range: range) == nil, "\(key): \(text)")
            #expect(!text.lowercased().contains("nothing will change"), "\(key): \(text)")
        }
    }

    @Test func views_use_the_copy_table() throws {
        let sources = Fixtures.packageRoot.appendingPathComponent("Sources/SceneryApp")
        let literal = try NSRegularExpression(pattern: #"(Text|Button|Label|Toggle|\.alert|\.help)\("[A-Za-z]"#)
        let files = FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil)?
            .compactMap { $0 as? URL }
            .filter { $0.pathExtension == "swift" } ?? []
        #expect(!files.isEmpty)
        for file in files {
            let text = try String(contentsOf: file, encoding: .utf8)
            let range = NSRange(text.startIndex..., in: text)
            #expect(literal.firstMatch(in: text, range: range) == nil, "\(file.lastPathComponent) has a string literal")
        }
    }
}
