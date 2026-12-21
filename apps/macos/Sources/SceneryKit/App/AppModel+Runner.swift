import Foundation

/// The Settings "Runner" section's actions. All of them run only for a Mac
/// with a runner (never in free mode), only on a click or when Settings
/// opens, and one at a time (`isBusy`). No timers, no polling.
extension AppModel {
    /// A runner is installed, or sync was turned on in this session.
    public var runnerControlsVisible: Bool {
        !leftoverAgent && (status?.hasRunner == true || handedOver)
    }

    /// The account footer's "Open Account settings": the Settings window on its Account pane.
    public func openAccountSettings() {
        requestedSettingsPane = .account
        openSettings()
    }

    /// The account footer at the bottom of the sidebar, from the same state as Settings > Account.
    public var accountFooter: AccountFooter {
        AccountFooter.make(teamsMode: isTeamsMode, status: status, section: runnerSection,
                           signInAgainRunning: signInAgainRunning, connectAvailable: enableVisible, busy: isBusy, displayName: accountDisplayName)
    }

    /// The signed-in person's name, from `scenery status --json` (`user_name`); nil when there is none worth showing.
    var accountDisplayName: String? { AccountFooter.displayName(userName: status?.userName, email: status?.user) }

    /// Settings shows the Scenery for Teams and report cards only in free mode.
    public var settingsFreeCardsVisible: Bool { !runnerControlsVisible }

    /// The section's rows and buttons; nil in free mode. With sync on but no
    /// status read, a notice and Refresh.
    public var runnerSection: RunnerSectionPresentation? { runnerSection(at: now()) }

    /// The same at a given time: the Runner pane re-reads it as the clock moves so "2 minutes ago" keeps counting.
    /// The Last sync row reads `lastSync`, the value the window subtitle shows.
    public func runnerSection(at time: Date) -> RunnerSectionPresentation? {
        guard runnerControlsVisible else { return nil }
        guard let s = status else { return .unknown }
        return RunnerSectionPresentation.make(
            s, lastSync: lastSync, appInstalledAgent: enableRecords.load()?.appInstalledAgent == true,
            toolErrors: runnerSync?.toolErrorCount, now: time)
    }

    /// The text "Copy for support" puts on the clipboard.
    public var supportText: String {
        RunnerSupportText.make(appVersion: appVersion, status: status, check: runnerCheck, sync: runnerSync,
                               home: home.path)
    }

    /// Returns the text for the clipboard (the view puts it there) and remembers it was copied.
    public func copySupportText() -> String {
        supportCopied = true
        return supportText
    }

    private func beginRunnerWork(_ work: RunnerWork) -> Bool {
        guard runnerControlsVisible, !isBusy, enable?.isRunning != true else { return false }
        isBusy = true
        runnerWork = work
        runnerMessage = nil
        supportCopied = false
        return true
    }

    private func endRunnerWork() {
        runnerWork = nil
        isBusy = false
    }

    private func failureText(_ error: Error) -> String {
        Copy.message(for: (error as? RunnerError) ?? .launchFailed(error.localizedDescription))
    }

    // MARK: Read

    /// Reads the runner's status again, and its tool errors when signed in (Settings opening, Refresh).
    public func refreshRunner() async {
        guard runnerControlsVisible, !isBusy else { return }
        isBusy = true
        runnerWork = .refreshing
        supportCopied = false
        await refreshStatus()
        if status?.signedIn == true { runnerSync = try? await runner.syncStatus() }
        runnerWork = nil
        isBusy = false
        // An explicit action starts a new cycle of start attempts.
        recovery.reset()
        await checkRunner(reread: false)
    }

    /// `scenery doctor --json` for the runner's own server, then `sync status`.
    public func runCheck() async {
        guard runnerSection?.checkVisible == true, beginRunnerWork(.checking) else { return }
        defer { endRunnerWork() }
        // The runner's own server, only when it is one the app accepts; with none, the runner's default.
        var registry: String?
        if let raw = status?.registry {
            guard let server = AppConfig.validRegistry(raw) else {
                runnerMessage = Copy.text(.runnerCheckNoServer)
                return
            }
            registry = server.absoluteString
        }
        do {
            runnerCheck = try await runner.doctor(registry: registry)
        } catch {
            runnerMessage = failureText(error)
            return
        }
        runnerSync = try? await runner.syncStatus()
        await refreshStatus()
    }

    // MARK: Restart

    public func requestRestart() {
        guard !isBusy, runnerSection?.restartVisible == true else { return }
        presentations.present(.restartRunnerConfirm)
    }

    public func cancelRestart() { presentations.dismiss(.restartRunnerConfirm) }

    /// Judged by the exit code first: 0 restarted (answering or not), 1 and 2 failed.
    func restartRunner() async {
        await performRestartRunner()
        recovery.reset()
        await checkRunner(reread: false)
    }

    private func performRestartRunner() async {
        presentations.dismiss(.restartRunnerConfirm)
        guard runnerSection?.restartVisible == true, beginRunnerWork(.restarting) else { return }
        defer { endRunnerWork() }
        let result: RestartResult
        do {
            result = try await runner.restartRunner()
        } catch {
            runnerMessage = failureText(error)
            return
        }
        if result.exitCode == 0 {
            runnerMessage = Copy.text(result.running ? .runnerRestarted : .runnerRestartNotAnswering)
        } else {
            // The app's own words: the runner's message names terminal commands.
            switch result.reason {
            case .notInstalled: runnerMessage = Copy.text(.runnerRestartNotInstalled)
            case .brew: runnerMessage = Copy.text(.runnerBrewRestartHint) + " " + Copy.text(.runnerBrewRestartCommand)
            case .failed, .unknown, .restarted: runnerMessage = Copy.text(.runnerRestartFailedPlain)
            }
        }
        await refreshStatus()
    }

    // MARK: Sign in again

    /// The runner cannot read its sign-in, the server ended the session, or a pkg or Homebrew runner is not
    /// signed in (`RunnerSectionPresentation.signInAgainVisible`): signs in once more to the runner's own
    /// server, for every install kind. The agent is not
    /// installed, removed or touched; on failure nothing changes and the Enable screen's kind of message shows.
    public func signInAgain() async {
        // The runner's own server, never a fallback: signing in to the wrong one is worse than not offering it.
        guard runnerSection?.signInAgainVisible == true, let handover,
              let server = AppConfig.validRegistry(status?.registry), beginRunnerWork(.signingIn) else { return }
        defer {
            signInAgainHandle = nil
            endRunnerWork()
        }
        signInAgainCancelled = false
        var code: Int32 = -1
        do {
            let handle = try handover.signIn(registry: server)
            signInAgainHandle = handle
            code = await handle.wait()
        } catch {
            code = -1
        }
        // Cancelled (Cancel, or quitting): nothing was signed in and nothing failed. An exit 0 that came in
        // late still counts as signed in, like the Enable screen.
        if signInAgainCancelled && code != 0 { return }
        guard code == 0 else {
            runnerMessage = Copy.text(.runnerSignInAgainFailed)
            return
        }
        await finishSigningInAgain()
    }

    /// After "Sign in again" or "Pair this Mac again" succeeded: read the status, turn start at login back on in
    /// Teams mode, and read the inventory and the sync state again.
    private func finishSigningInAgain() async {
        await refreshStatus()
        // Signed in again on a Teams Mac: start at login again (sign out turned it off).
        if isTeamsMode && runnerStatusKnown { turnLoginItemOn() }
        do {
            adopt(try await runner.inventory())
        } catch let e as RunnerError {
            self.error = e
        } catch {
            self.error = .launchFailed(error.localizedDescription)
        }
        if status?.signedIn == true { runnerSync = try? await runner.syncStatus() }
    }

    /// Stops the browser sign-in that "Sign in again" started.
    public func cancelSignInAgain() {
        guard let handle = signInAgainHandle else { return }
        signInAgainCancelled = true
        handle.cancel()
    }

    // MARK: Pair this Mac again

    /// IT revoked this Mac (`sign_in: "revoked"`): opens the pairing sheet (`RunnerSectionPresentation.pairAgainVisible`).
    public func requestPairAgain() {
        guard !isBusy, runnerSection?.pairAgainVisible == true else { return }
        pairError = nil
        presentations.present(.pairAgain)
    }

    /// The portal page where a pairing code is issued (`/portal/devices?pair=1` opens My Devices with the pairing
    /// steps), on the runner's own server: nil when that server is not known, never a fallback.
    public var pairingPageURL: URL? {
        AppConfig.validRegistry(status?.registry).map { PortalLinks.url(for: .pairDevice, registry: $0) }
    }

    /// The sheet's link button: opens the portal page that issues the code.
    public func openPairingPage() {
        guard let url = pairingPageURL else { return }
        urlOpener(url)
    }

    /// Runs `scenery auth pair` with `code` against the runner's own server (never a fallback). The agent is not
    /// installed, removed or touched. A failure stays in the sheet with the runner's message; success closes it
    /// and goes on like "Sign in again" (pairing also signs in).
    public func pairAgain(code input: String) async {
        let code = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty, runnerSection?.pairAgainVisible == true, let handover,
              let server = AppConfig.validRegistry(status?.registry), beginRunnerWork(.pairing) else { return }
        defer {
            pairHandle = nil
            endRunnerWork()
        }
        pairCancelled = false
        pairError = nil
        var result = PairResult(exitCode: -1, message: "")
        do {
            let handle = try handover.pair(registry: server, code: code)
            pairHandle = handle
            result = await handle.wait()
        } catch {
            result = PairResult(exitCode: -1, message: "")
        }
        // Cancelled (Cancel, Escape, quitting): nothing was paired and nothing failed. An exit 0 that came in late
        // still counts as paired.
        if pairCancelled && result.exitCode != 0 { return }
        guard result.exitCode == 0 else {
            pairError = RunnerText.detail(result.message, home: home) ?? Copy.text(.pairSheetFailed)
            return
        }
        presentations.dismiss(.pairAgain)
        await finishSigningInAgain()
    }

    /// Cancel or Escape: stops a running pairing and closes the sheet.
    public func cancelPairAgain() {
        if let handle = pairHandle {
            pairCancelled = true
            handle.cancel()
        }
        pairError = nil
        presentations.dismiss(.pairAgain)
    }

    // MARK: Sign out

    public func requestSignOut() {
        guard !isBusy, canSignOut else { return }
        presentations.present(.signOutConfirm)
    }

    /// Sign out needs the runner's own server: without it `auth logout` would
    /// fall back to the production default and could sign out of the wrong one.
    private var canSignOut: Bool {
        runnerSection?.signOutVisible == true && AppConfig.validRegistry(status?.registry) != nil
    }

    public func cancelSignOut() { presentations.dismiss(.signOutConfirm) }

    /// Sign out is offered only for the app's own runner, so it always goes too.
    public var signOutConfirmation: Confirmation {
        Confirmation(title: Copy.text(.signOutConfirmTitle), message: Copy.text(.signOutConfirmBody),
                     confirmLabel: Copy.text(.signOutConfirmButton), cancelLabel: Copy.text(.cancel))
    }

    /// Signs out of the server the runner is signed in to (its own registry,
    /// never the app's), takes off the agent only when the app installed it,
    /// and goes where the launch rule says. Skills, plugins and backups are not touched.
    func signOut() async {
        guard await signOutRun() else { return }
        // A runner remains and no scan is saved: the list scans, as at launch (the sign-out's busy state is over).
        await scanIfListHasNoScan()
    }

    /// The sign-out itself; true when it went through (the route was decided again).
    private func signOutRun() async -> Bool {
        presentations.dismiss(.signOutConfirm)
        guard canSignOut, beginRunnerWork(.signingOut) else { return false }
        defer { endRunnerWork() }
        let result: SignOutResult
        do {
            result = try await runner.signOut(registry: status?.registry)
        } catch {
            runnerMessage = failureText(error)
            return false
        }
        // Its data could not be read: nothing was signed out, so nothing else changes.
        guard result.exitCode == 0 else {
            runnerMessage = RunnerText.detail(result.message, home: home).map { Copy.format(.runnerSignOutFailed, $0) }
                ?? Copy.text(.runnerSignOutFailedPlain)
            return false
        }
        var removal = AppAgentRemoval.notTheApps
        if let handover {
            removal = await AppAgent.removeIfAppInstalled(records: enableRecords, client: handover)
        }
        handedOver = false
        syncNotice = nil
        loginItem.set(false)
        runnerCheck = nil
        runnerSync = nil
        await refreshStatus()
        route = LaunchRouter.route(status: status, saved: saved, teamsMode: status?.hasRunner == true)
        // The user may land on Welcome, Results or Status: the app-level notice shows on all of them.
        if removal == .failed {
            launchNotice = Copy.text(.runnerSignedOutAgentKept)
        } else if !result.signedOut {
            launchNotice = Copy.text(.runnerSignedOutNotSignedIn)
        } else if !result.sessionRevoked {
            launchNotice = Copy.text(.runnerSignedOutOffline)
        } else {
            launchNotice = Copy.text(.runnerSignedOut)
        }
        return true
    }

    // MARK: Restore original setup, in Settings

    /// Which Restore original setup the Settings window offers: the free-mode restore (`local restore`), the
    /// full one for a runner on this Mac (`scenery uninstall --yes`, formerly on Status), a note when IT
    /// manages Scenery here, or nothing.
    public var settingsRestore: SettingsRestore {
        if restoreOnFullRunnerVisible && (status?.hasRunner == true || handedOver) { return .full }
        if status?.hasRunner == true { return .managedByIT }
        return restoreAvailable ? .free : .none
    }

    /// Settings' "Restore original setup…": asks first, in the Settings window. The result (the restore report,
    /// or what the runner printed) shows in the main window, which comes to the front.
    public func requestSettingsRestore() {
        switch settingsRestore {
        case .free: requestRestore()
        case .full: requestFullRunnerRestore()
        case .managedByIT, .none: break
        }
    }
}

/// What Settings offers for putting the original setup back.
public enum SettingsRestore: Equatable { case free, full, managedByIT, none }
