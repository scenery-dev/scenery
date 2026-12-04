import SceneryKit
import SwiftUI

/// One item's page, shown in place of the table: what it is, where it is, its
/// state and every finding of the basic check. Says nothing that implies the item is fine.
struct ItemDetailView: View {
    let detail: DetailPresentation
    let isBusy: Bool
    let onBack: () -> Void
    let onAction: (RowAction) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Metric.gapLarge) {
            Button(action: onBack) {
                HStack(spacing: 6) {
                    Image(systemName: "chevron.left").accessibilityHidden(true)
                    Text(Copy.text(.detailBack))
                }
            }
            .buttonStyle(ScnButtonStyle(.ghost, size: .sm))
            .keyboardShortcut(.cancelAction)
            titleRow
            detailsCard
            if !detail.findings.isEmpty || detail.verdict == .none { findingsCard }
            if let note = detail.notFullyCheckedNote {
                Text(note)
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .scnNotice(tone: .orange)
            }
            actionsRow
            Text(detail.scopeNote)
                .font(Theme.Font.note)
                .foregroundColor(Theme.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var titleRow: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(detail.name)
                .font(Theme.Font.pageTitle)
                .kerning(Theme.Metric.pageTitleTracking)
                .foregroundColor(Theme.text)
                .lineLimit(2)
                .truncationMode(.middle)
            ChipView(text: detail.kindLabel, tone: .gray)
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    private var detailsCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            field(.detailClient) {
                Text(detail.clientLabel).font(Theme.Font.small).foregroundColor(Theme.text)
            }
            field(.detailPath) {
                Text(detail.path)
                    .font(Theme.Font.mono)
                    .foregroundColor(Theme.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            field(.detailState) {
                HStack(spacing: 10) {
                    if !detail.stateText.isEmpty, !isLabel {
                        Text(detail.stateText).font(Theme.Font.small).foregroundColor(Theme.text)
                    }
                    StateControlView(control: detail.stateControl, isTeamsFeature: detail.actions.contains(.teamsFeature),
                                     isBusy: isBusy, onAction: onAction)
                }
            }
            field(.detailCheck) {
                VStack(alignment: .leading, spacing: 6) {
                    VerdictChip(verdict: detail.verdict)
                    // "Not checked" is the chip alone; the note below explains it.
                    if detail.verdict != .notChecked {
                        Text(detail.checkText)
                            .font(Theme.Font.small)
                            .foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    private var isLabel: Bool { if case .label = detail.stateControl { return true } else { return false } }

    private func field<Content: View>(_ key: CopyKey, @ViewBuilder _ content: () -> Content) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 16) {
            Text(Copy.text(key).uppercased())
                .font(Theme.Font.micro)
                .kerning(Theme.Metric.microTracking)
                .foregroundColor(Theme.textMuted)
                .frame(width: 92, alignment: .leading)
            content().frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var findingsCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(Copy.text(.detailFindings))
                .font(Theme.Font.sectionTitle)
                .foregroundColor(Theme.text)
            if detail.findings.isEmpty {
                Text(Copy.text(.detailNoFindings))
                    .font(Theme.Font.small)
                    .foregroundColor(Theme.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                ForEach(Array(detail.findings.enumerated()), id: \.offset) { index, finding in
                    if index > 0 { ScnRowDivider() }
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        ChipView(text: finding.severityLabel, tone: finding.severity == .critical ? .red : .orange)
                            .frame(width: 84, alignment: .leading)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(finding.message)
                                .font(Theme.Font.small)
                                .foregroundColor(Theme.text)
                                .fixedSize(horizontal: false, vertical: true)
                            Text([finding.ruleId, finding.location].filter { !$0.isEmpty }.joined(separator: " · "))
                                .font(Theme.Font.mono)
                                .foregroundColor(Theme.textMuted)
                                .textSelection(.enabled)
                        }
                        Spacer(minLength: 0)
                    }
                    .accessibilityElement(children: .combine)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard()
    }

    @ViewBuilder private var actionsRow: some View {
        let share = detail.moreActions.contains(.shareWithTeam)
        let remove = detail.moreActions.contains(.remove)
        if share || remove {
            HStack(spacing: 12) {
                if share {
                    Button(RowActionTitle.text(.shareWithTeam)) { onAction(.shareWithTeam) }
                        .buttonStyle(ScnButtonStyle(.secondary))
                }
                if remove {
                    Button(RowActionTitle.text(.remove)) { onAction(.remove) }
                        .buttonStyle(ScnButtonStyle(.danger))
                }
            }
            .disabled(isBusy)
        }
    }
}
