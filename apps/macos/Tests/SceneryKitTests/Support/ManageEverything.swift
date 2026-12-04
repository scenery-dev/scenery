import Foundation
@testable import SceneryKit

extension AppModel {
    /// Manages every copy the table offers Manage for (what the removed "Manage all" button did).
    func manageAll() async {
        guard let inventory = saved?.snapshot.inventory else { return }
        let manageable = Set(inventory.items.filter {
            RowPresenter.make($0, managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed)
                .actions.contains(.manage)
        }.map(\.id))
        let rows = ResultsSections.rows(inventory, managementAllowed: managementAllowed, actionsAllowed: rowActionsAllowed)
        await manage(ids: rows.filter { $0.actions.contains(.manage) }.flatMap(\.ids).filter(manageable.contains))
    }
}
