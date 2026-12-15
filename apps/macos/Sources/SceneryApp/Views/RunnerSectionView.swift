import SceneryKit
import SwiftUI

/// The Settings "Runner" section: what the runner on this Mac is doing, a
/// check, Restart, Sign out and Refresh. Free mode shows only a lock.
struct RunnerSectionView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if let section = model.runnerSection {
            VStack(alignment: .leading, spacing: 12) {
                DetailForm {
                    ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                        DetailFieldRow(label: row.label) {
                            Text(row.value).font(row.isCode ? Theme.Font.mono : Theme.Font.small)
                                .foregroundColor(Theme.text)
                                .fixedSize(horizontal: false, vertical: true)
                                .textSelection(.enabled)
                        }
                    }
                }
                if let unknown = section.detailsUnknown {
                    Text(unknown).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .scnNotice(tone: .info)
                }
                buttons(section)
                if let work = model.runnerWork {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text(Copy.text(Self.workText(work))).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    }
                }
                if model.supportCopied {
                    Text(Copy.text(.runnerCopied)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                }
                if let message = model.runnerMessage {
                    Text(message).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
                if let command = section.brewRestartCommand {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(Copy.text(.runnerBrewRestartHint)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                        Text(command).font(Theme.Font.mono).foregroundColor(Theme.text).textSelection(.enabled)
                    }
                }
                if let note = section.pairAgainNote ?? section.signInAgainNote ?? section.signOutNote {
                    Text(note).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let check = model.runnerCheck {
                    checkRows(DoctorPresentation.rows(check))
                }
            }
        } else {
            HStack(spacing: 8) {
                Image(systemName: "lock.fill")
                    .font(.system(size: 13))
                    .foregroundColor(Theme.textMuted)
                Text(Copy.text(.settingsRunnerLocked)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
            }
            .frame(minHeight: 28, alignment: .leading)
            .help(Copy.text(.teamsLockHelp))
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Copy.text(.settingsRunnerLocked) + ". " + Copy.text(.teamsLockHelp))
        }
    }

    private static func workText(_ work: AppModel.RunnerWork) -> CopyKey {
        switch work {
        case .refreshing: return .runnerRefreshing
        case .checking: return .runnerChecking
        case .restarting: return .runnerRestarting
        case .signingOut: return .runnerSigningOut
        case .signingIn: return .runnerSigningInAgain
        case .pairing: return .runnerPairing
        }
    }

    /// One row under the facts: the check and what to send support first (Run a check is the one prominent
    /// button), then Restart runner… and Sign out… (destructive) at the trailing edge. Refresh and the portal sit
    /// in the section's heading row.
    private func buttons(_ section: RunnerSectionPresentation) -> some View {
        let busy = model.isBusy
        return HStack(spacing: 8) {
            if model.signInAgainRunning {
                // The browser sign-in is open: the way out, as on the Enable screen.
                Button(Copy.text(.cancel)) { model.cancelSignInAgain() }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .accessibilityLabel(Copy.text(.cancel))
            } else if section.pairAgainVisible {
                // IT revoked this Mac: the pairing sheet (code from the portal).
                Button(Copy.text(.runnerPairAgain)) { model.requestPairAgain() }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .disabled(busy)
                    .accessibilityLabel(Copy.text(.runnerPairAgain))
            } else if section.signInAgainVisible {
                Button(Copy.text(.runnerSignInAgain)) { Task { await model.signInAgain() } }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .disabled(busy)
                    .accessibilityLabel(Copy.text(.runnerSignInAgain))
            }
            if section.checkVisible {
                Button(Copy.text(.runnerRunCheck)) { Task { await model.runCheck() } }
                    .buttonStyle(ScnButtonStyle(section.signInAgainVisible || section.pairAgainVisible
                                                    ? .secondary : .primary, size: .sm))
                    .disabled(busy)
            }
            Button(Copy.text(.runnerCopyForSupport)) { Pasteboard.copy(model.copySupportText()) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
            Spacer(minLength: 12)
            if section.restartVisible {
                Button(Copy.text(.runnerRestart)) { model.requestRestart() }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .fixedSize()
                    .disabled(busy)
            }
            if section.signOutVisible {
                Button(Copy.text(.runnerSignOut)) { model.requestSignOut() }
                    .buttonStyle(ScnButtonStyle(.danger, size: .sm))
                    .disabled(busy || section.signOutNote != nil)
            }
        }
        .lineLimit(1)
        .fixedSize(horizontal: false, vertical: true)
    }

    /// Refresh and the portal, in the Runner section's heading row (`SettingsView`).
    @ViewBuilder static func headingActions(_ model: AppModel) -> some View {
        if model.runnerSection != nil {
            Button(Copy.text(.runnerRefresh)) { Task { await model.refreshRunner() } }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .fixedSize()
                .disabled(model.isBusy)
            // Opening a page runs nothing, so it stays available while a command runs.
            Button(Copy.text(.openPortal)) { model.openPortal(.home) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .fixedSize()
                .accessibilityLabel(Copy.text(.openPortal))
                .accessibilityHint(Copy.text(.opensInBrowser))
        }
    }

    /// The check's results in one card: a failure or a warning shows the app's own mark (shape and colour); a
    /// check that passed shows none, since nothing says a part is fine.
    private func checkRows(_ rows: [CheckRow]) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                HStack(alignment: .top, spacing: 10) {
                    RowMarkView(mark: row.mark, help: Self.word(row.status), size: 14)
                        .padding(.top, 2)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(row.label).font(Theme.Font.small).foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                        if let detail = row.detail, !detail.isEmpty {
                            Text(detail).font(Theme.Font.mono).foregroundColor(Theme.textMuted)
                                .fixedSize(horizontal: false, vertical: true)
                                .textSelection(.enabled)
                        }
                    }
                    Spacer(minLength: 0)
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel([Self.word(row.status), row.label, row.detail ?? ""]
                    .filter { !$0.isEmpty }.joined(separator: ". "))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .scnCard(padding: EdgeInsets(top: 14, leading: 16, bottom: 14, trailing: 16))
    }

    static func word(_ status: DoctorStatus) -> String {
        switch status {
        case .ok: return Copy.text(.runnerCheckOk)
        case .warn: return Copy.text(.runnerCheckWarn)
        case .fail: return Copy.text(.runnerCheckFail)
        case .unknown: return Copy.text(.runnerVersionUnknown)
        }
    }
}
