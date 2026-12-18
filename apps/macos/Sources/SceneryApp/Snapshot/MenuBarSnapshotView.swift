#if DEBUG
import AppKit
import SceneryKit
import SwiftUI

/// Snapshot only: the menu bar item and its menu drawn from `MenuBarModel.entries` (an open `NSMenu` cannot be
/// drawn into a bitmap), with the real template icon from `MenuBarIcon`. The lines, order, key equivalents and the
/// dot are the model's; the panel's fill, corner and type only imitate the system menu.
struct MenuBarSnapshotView: View {
    let entries: [MenuEntry]
    let dot: Bool
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(alignment: .trailing, spacing: 6) {
            HStack(spacing: 14) {
                Image(nsImage: MenuBarIcon.image(badge: dot))
                    .renderingMode(.template)
                    .padding(.horizontal, 4)
                    .background(RoundedRectangle(cornerRadius: 5).fill(Color.primary.opacity(0.12)))
                Text(verbatim: "Thu 17 Dec 9:41").font(.system(size: 13))
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 4)
            panel
        }
        .foregroundColor(.primary)
        .padding(16)
        .background(Color(NSColor.underPageBackgroundColor))
    }

    private var panel: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in line(entry) }
        }
        .padding(.vertical, 6)
        .frame(width: 300, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color(NSColor.controlBackgroundColor)))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.primary.opacity(0.15), lineWidth: 1))
    }

    @ViewBuilder private func line(_ entry: MenuEntry) -> some View {
        switch entry.kind {
        case .separator:
            Divider().padding(.vertical, 5).padding(.horizontal, 10)
        case .status:
            Text(entry.title).font(.system(size: 13)).foregroundColor(.secondary).padding(.horizontal, 14).padding(.vertical, 3)
        case .needsYou where !entry.enabled:
            Text(entry.title).font(.system(size: 13)).foregroundColor(.secondary).padding(.horizontal, 14).padding(.vertical, 3)
        case .needsYou:
            Text(entry.title).font(.system(size: 11, weight: .medium)).foregroundColor(.secondary)
                .padding(.horizontal, 14).padding(.vertical, 3)
        case .tool:
            HStack {
                Text(entry.title)
                Spacer()
                Text(entry.detail).foregroundColor(.secondary)
            }
            .font(.system(size: 13)).padding(.horizontal, 14).padding(.vertical, 3)
        default:
            HStack {
                Text(entry.title).foregroundColor(entry.enabled ? .primary : .secondary)
                Spacer()
                if !entry.keyEquivalent.isEmpty {
                    Text("\u{2318}" + entry.keyEquivalent.uppercased()).foregroundColor(.secondary)
                }
            }
            .font(.system(size: 13)).padding(.horizontal, 14).padding(.vertical, 3)
        }
    }
}

@MainActor
final class SnapshotObserver: RunnerChangeObserving {
    func start(onChange: @escaping @MainActor () -> Void) {}
    func stop() {}
}
#endif
