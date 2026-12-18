import Foundation

/// One column of a tool table. `width` nil means flexible; the action column is always last and untitled.
public struct ColumnSpec: Equatable {
    public let id: String
    public let title: String
    public let width: CGFloat?
    public let sortable: Bool
    /// The least a flexible column keeps (the table scrolls sideways before it gets narrower).
    public let minWidth: CGFloat

    public init(id: String, title: String, width: CGFloat?, sortable: Bool = true, minWidth: CGFloat = 120) {
        self.id = id
        self.title = title
        self.width = width
        self.sortable = sortable
        self.minWidth = minWidth
    }
}

/// The columns of every tool table, in points.
public enum ToolColumns {
    private static func col(_ id: String, _ key: CopyKey, _ width: CGFloat?) -> ColumnSpec {
        ColumnSpec(id: id, title: Copy.text(key), width: width)
    }

    private static func actions(_ width: CGFloat) -> ColumnSpec {
        ColumnSpec(id: "actions", title: "", width: width, sortable: false)
    }

    /// All tools and the kind lists. `minimum` is the narrowest window; `anyRemovedRow` widens the action column
    /// for Undo beside the "...".
    public static func allTools(teamsMode: Bool, minimum: Bool, anyRemovedRow: Bool) -> [ColumnSpec] {
        let action = actions(anyRemovedRow ? 76 : 36)
        if teamsMode {
            return [col("name", .columnName, nil), col("kind", .columnKind, 140), col("status", .columnStatus, 180), action]
        }
        return [col("name", .columnName, nil), col("kind", .columnKind, minimum ? 104 : 130),
                col("where", .columnWhere, minimum ? 100 : 140), col("status", .columnStatus, minimum ? 118 : 150),
                col("check", .columnCheck, minimum ? 100 : 130), action]
    }

    public static func actionNeeded(teamsMode: Bool) -> [ColumnSpec] {
        if teamsMode {
            // Only Held rows are listed, so Status is a short word; Name keeps at least 160 pt at the 900 pt window.
            return [col("name", .columnName, nil), col("kind", .columnKind, 96), col("status", .columnStatus, 80),
                    col("why", .columnWhy, 170), actions(144)]
        }
        return [col("name", .columnName, 200), col("kind", .columnKind, 110), col("why", .columnWhy, nil), actions(170)]
    }

    public static func archive() -> [ColumnSpec] {
        [col("name", .columnName, nil), col("kind", .columnKind, 130), col("removed", .columnRemoved, 160), actions(112)]
    }

    /// A repository's catalog. Description is the flexible column and gives way first: `minimum` (the 900 pt
    /// window) narrows the others so it keeps 80 pt.
    public static func catalog(minimum: Bool) -> [ColumnSpec] {
        let description = ColumnSpec(id: "description", title: Copy.text(.columnDescription), width: nil, minWidth: 80)
        if minimum {
            return [col("name", .columnName, 150), col("kind", .columnKind, 104), description,
                    col("check", .columnCheck, 108), col("status", .columnStatus, 120), actions(104)]
        }
        return [col("name", .columnName, 170), col("kind", .columnKind, 130), description,
                col("check", .columnCheck, 120), col("status", .columnStatus, 130), actions(104)]
    }
}
