import SceneryKit
import SwiftUI

/// The Settings "Runner" section: what the runner on this Mac is doing, a
/// check, Restart, Sign out and Refresh. Free mode shows only a lock.
struct RunnerSectionView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        if let section = model.runnerSection {
            VStack(alignment: .leading, spacing: 12) {
                ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        Text(row.label).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            .frame(width: 190, alignment: .leading)
                        Text(row.value).font(row.isCode ? Theme.Font.mono : Theme.Font.small).foregroundColor(Theme.text)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                        Spacer(minLength: 0)
                    }
                    .accessibilityElement(children: .combine)
                }
                if let unknown = section.detailsUnknown {
                    Text(unknown).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .scnNotice(tone: .blue)
                }
                if let command = section.brewRestartCommand {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(Copy.text(.runnerBrewRestartHint)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                        Text(command).font(Theme.Font.mono).foregroundColor(Theme.text).textSelection(.enabled)
                    }
                }
                if let note = section.signInAgainNote ?? section.signOutNote {
                    Text(note).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let message = model.runnerMessage {
                    Text(message).font(Theme.Font.small).foregroundColor(Theme.text)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
                buttons(section)
                if let work = model.runnerWork {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text(Copy.text(Self.workText(work))).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                    }
                }
                if let check = model.runnerCheck {
                    Divider()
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
        }
    }

    private func buttons(_ section: RunnerSectionPresentation) -> some View {
        let busy = model.isBusy
        return HStack(spacing: 8) {
            if model.signInAgainRunning {
                // The browser sign-in is open: the way out, as on the Enable screen.
                Button(Copy.text(.cancel)) { model.cancelSignInAgain() }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .accessibilityLabel(Copy.text(.cancel))
            } else if section.signInAgainVisible {
                Button(Copy.text(.runnerSignInAgain)) { Task { await model.signInAgain() } }
                    .buttonStyle(ScnButtonStyle(.primary, size: .sm))
                    .disabled(busy)
                    .accessibilityLabel(Copy.text(.runnerSignInAgain))
            }
            if section.checkVisible {
                Button(Copy.text(.runnerRunCheck)) { Task { await model.runCheck() } }
                    .buttonStyle(ScnButtonStyle(section.signInAgainVisible ? .secondary : .primary, size: .sm))
                    .disabled(busy)
            }
            if section.restartVisible {
                Button(Copy.text(.runnerRestart)) { model.requestRestart() }
                    .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                    .disabled(busy)
            }
            Button(Copy.text(.runnerRefresh)) { Task { await model.refreshRunner() } }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .disabled(busy)
            // Opening a page runs nothing, so it stays available while a command runs.
            Button(Copy.text(.openPortal)) { model.openPortal(.home) }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                .accessibilityLabel(Copy.text(.openPortal))
            if section.signOutVisible {
                Spacer(minLength: 12)
                Button(Copy.text(.runnerSignOut)) { model.requestSignOut() }
                    .buttonStyle(ScnButtonStyle(.danger, size: .sm))
                    .disabled(busy || section.signOutNote != nil)
            }
        }
        .lineLimit(1)
    }

    private func checkRows(_ rows: [CheckRow]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: Self.icon(row.status))
                        .foregroundColor(Self.color(row.status))
                        .frame(width: 18)
                        .accessibilityLabel(Self.word(row.status))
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
            }
            HStack(spacing: 10) {
                Button(Copy.text(.runnerCopyForSupport)) {
                    Pasteboard.copy(model.copySupportText())
                }
                .buttonStyle(ScnButtonStyle(.secondary, size: .sm))
                if model.supportCopied {
                    Text(Copy.text(.runnerCopied)).font(Theme.Font.small).foregroundColor(Theme.textMuted)
                }
            }
        }
    }

    static func icon(_ status: DoctorStatus) -> String {
        switch status {
        case .ok: return "checkmark.circle.fill"
        case .warn: return "exclamationmark.triangle.fill"
        case .fail: return "xmark.octagon.fill"
        case .unknown: return "questionmark.circle"
        }
    }

    static func color(_ status: DoctorStatus) -> Color {
        switch status {
        case .ok: return Theme.green
        case .warn: return Theme.orange
        case .fail: return Theme.red
        case .unknown: return Theme.textMuted
        }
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
