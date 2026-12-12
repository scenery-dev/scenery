import Foundation

/// Text for the results header.
public enum ResultsModel {
    /// "12 skills · 3 plugins · 5 MCP servers".
    public static func countsLine(_ counts: Counts) -> String {
        [
            counts.skills == 1 ? Copy.text(.countSkillOne) : Copy.format(.countSkillMany, counts.skills),
            counts.plugins == 1 ? Copy.text(.countPluginOne) : Copy.format(.countPluginMany, counts.plugins),
            counts.mcpServers == 1 ? Copy.text(.countMcpOne) : Copy.format(.countMcpMany, counts.mcpServers),
        ].joined(separator: " · ")
    }

    /// "scanned 3 hours ago".
    public static func scannedText(_ inventory: Inventory, now: Date = Date()) -> String {
        guard let date = inventory.scannedDate else { return Copy.format(.scannedAt, inventory.scannedAt) }
        // Under a minute (or a scan time a little ahead of this clock) would
        // read "in 0 seconds", a future time.
        if now.timeIntervalSince(date) < 60 { return Copy.text(.scannedJustNow) }
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        return Copy.format(.scannedAt, formatter.localizedString(for: date, relativeTo: now))
    }

    /// The scan time in full, for the hover text.
    public static func scannedAbsolute(_ inventory: Inventory) -> String {
        guard let date = inventory.scannedDate else { return inventory.scannedAt }
        let formatter = DateFormatter()
        formatter.dateStyle = .medium
        formatter.timeStyle = .medium
        return formatter.string(from: date)
    }
}
