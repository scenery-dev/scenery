import Foundation
import Testing
@testable import SceneryKit

/// Show in Finder never goes to a path that is not there: Finder's own call does nothing for one.
@MainActor
struct RevealPlaceTests {
    private let home = URL(fileURLWithPath: "/Users/ada")

    @Test func anExistingItemInAHiddenFolderIsRevealedItself() {
        let there: Set<String> = ["/Users/ada/.claude/skills/notes"]
        #expect(ChooseCopyPresentation.revealPlace("~/.claude/skills/notes", home: home, exists: { there.contains($0) })
                == .item(URL(fileURLWithPath: "/Users/ada/.claude/skills/notes")))
    }

    @Test func aMissingItemRevealsTheNearestFolderAboveIt() {
        let there: Set<String> = ["/Users/ada/Library/Application Support/Scenery"]
        #expect(ChooseCopyPresentation.revealPlace("~/Library/Application Support/Scenery/restore-backups/1/sync-use/notes",
                                                   home: home, exists: { there.contains($0) })
                == .nearestFolder(URL(fileURLWithPath: "/Users/ada/Library/Application Support/Scenery", isDirectory: true)))
    }

    @Test func nothingThereAtAllIsGone() {
        #expect(ChooseCopyPresentation.revealPlace("~/x/y", home: home, exists: { _ in false }) == .gone)
        #expect(ChooseCopyPresentation.revealPlace("/nowhere/x", home: home, exists: { _ in false }) == .gone)
    }

    @Test func theModelRevealsTheFolderOrSaysItIsGone() async throws {
        final class Box: @unchecked Sendable { var urls: [URL] = [] }
        let box = Box()
        let there: Set<String> = ["/Users/ada/Library"]
        let folder = tempFolder(); defer { cleanUp(folder) }
        let m = AppModel(runner: try FakeRunnerClient(inventory: "inventory-teams.json", local: "local-disable-teams.json"),
                         scans: ScanStore(folder: folder), appState: AppStateStore(folder: folder),
                         home: home, revealCopy: { box.urls.append($0) }, pathExists: { there.contains($0) })
        m.showBackupInFinder("~/Library/gone/backup")
        #expect(box.urls == [URL(fileURLWithPath: "/Users/ada/Library", isDirectory: true)])
        #expect(m.actionMessage == nil)
        m.showBackupInFinder("~/elsewhere/backup")
        #expect(box.urls.count == 1)
        #expect(m.actionMessage == Copy.text(.restoreNotThere))
    }
}
