//! The hidden window, the notification area icon, the menu and the message
//! loop. The controller decides; this module draws and feeds it.
//!
//! Re-entrancy: modal loops (the menu, every dialog) and `Shell_NotifyIconW`
//! can dispatch messages back into the window procedure. The tray's state
//! lives in one thread-local `RefCell` that is never borrowed across a
//! modal call; a message that arrives while it is borrowed is posted again
//! for later. Modal steps (menu, dialogs) run one at a time from a queue.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WAIT_FAILED, WAIT_OBJECT_0,
    WAIT_TIMEOUT, WPARAM,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{CreateMutexW, INFINITE};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_GUID, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
    NIIF_LARGE_ICON, NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, GetSystemMetrics, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenuEx, TranslateMessage, HICON,
    LR_DEFAULTCOLOR, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE,
    QS_ALLINPUT, SM_CXICON, SM_CXSMICON, SM_MENUDROPALIGNMENT, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU,
    WM_DESTROY, WM_ENDSESSION, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_QUIT, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use crate::controller::{Controller, Effect, Event};
use crate::copy;
use crate::model::{menu_for, needs_attention, tooltip, Action, DaemonSeen, MenuItem};
use crate::runner::{ActionResult, Runner};

use super::dialogs::{self, wide};
use super::worker::{Done, Job, Worker};
use super::DaemonControl;

/// The icon's callback message, and "a worker result is waiting".
const WM_TRAY: u32 = WM_APP + 1;
const WM_DONE: u32 = WM_APP + 2;
/// The supervisor's waker: the daemon started or exited.
const WM_DAEMON: u32 = WM_APP + 3;
/// `NIN_SELECT | NINF_KEY`: Enter or Space on the focused icon.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const ICON_ID: u32 = 1;
/// Fixed ids, so Windows remembers where the user put the icon. Windows
/// ties an id to the exe's path, so debug builds (run from anywhere) use
/// their own; when the id is refused the icon is added without one.
#[cfg(not(debug_assertions))]
const ICON_GUID: GUID = GUID::from_u128(0xa37bb8d8_5c4d_49a6_8963_1e0a61e4f143);
#[cfg(debug_assertions)]
const ICON_GUID: GUID = GUID::from_u128(0x5b3d23f1_590d_4ffd_953a_bd4992c50c81);

const TRAY_ICO: &[u8] = include_bytes!("../../assets/tray.ico");
const ATTENTION_ICO: &[u8] = include_bytes!("../../assets/tray-attention.ico");

/// How long an opening menu waits for its fresh status read before it
/// shows the last known state. Armed only by a click.
const MENU_WAIT_MS: u64 = 1000;

const FIRST_RUN_KEY: &str = "Software\\Scenery";
const FIRST_RUN_VALUE: &str = "TrayFirstRunShown";

/// Menu command ids: `MENU_ID_BASE + index in ACTIONS`. 0 is "nothing".
const MENU_ID_BASE: usize = 100;
const ACTIONS: [Action; 6] = [
    Action::SignIn,
    Action::PairAgain,
    Action::Restart,
    Action::RunCheck,
    Action::OpenPortal,
    Action::SignOut,
];

/// `RegisterWindowMessageW("TaskbarCreated")`: Explorer (re)started.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// The named mutex that keeps one tray per user.
pub(crate) struct SingleInstance {
    _mutex: Option<OwnedHandle>,
}

impl SingleInstance {
    /// `None` when another `scenery-agent.exe` of this user holds
    /// `Local\scenery-agent-<SID>`. When the mutex cannot be made at all
    /// the tray still runs (a second one is then possible).
    pub(crate) fn claim() -> Option<SingleInstance> {
        let Ok(sid) = scenery_ipc::windows_security::current_user_sid_string() else {
            return Some(SingleInstance { _mutex: None });
        };
        let name = wide(&format!(r"Local\scenery-agent-{sid}"));
        let mut attrs = scenery_ipc::windows_security::owner_only_security_attributes().ok();
        let attrs_ptr = match attrs.as_mut() {
            Some(a) => a.as_mut_ptr() as *const SECURITY_ATTRIBUTES,
            None => std::ptr::null(),
        };
        // SAFETY: `name` is NUL-terminated; `attrs` outlives the call.
        let raw = unsafe { CreateMutexW(attrs_ptr, 0, name.as_ptr()) };
        // Read before any other call can overwrite it.
        // SAFETY: no preconditions.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if raw.is_null() {
            // Access denied means another account's object of this name
            // exists; this user's tray still runs.
            return Some(SingleInstance { _mutex: None });
        }
        // SAFETY: a handle CreateMutexW just returned to us.
        let mutex = unsafe { OwnedHandle::from_raw_handle(raw) };
        if existed {
            return None;
        }
        Some(SingleInstance {
            _mutex: Some(mutex),
        })
    }
}

/// The normal and attention icons at the notification area's size, and
/// the large one for notifications.
struct Icons {
    normal: HICON,
    attention: HICON,
    large: HICON,
}

impl Icons {
    fn load() -> Icons {
        // SAFETY: no preconditions.
        let dpi = unsafe { GetDpiForSystem() };
        // SAFETY: no preconditions.
        let small = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.max(16);
        // SAFETY: no preconditions.
        let large = unsafe { GetSystemMetricsForDpi(SM_CXICON, dpi) }.max(32);
        Icons {
            normal: icon_from_ico(TRAY_ICO, small),
            attention: icon_from_ico(ATTENTION_ICO, small),
            large: icon_from_ico(TRAY_ICO, large),
        }
    }
}

impl Drop for Icons {
    fn drop(&mut self) {
        for icon in [self.normal, self.attention, self.large] {
            if !icon.is_null() {
                // SAFETY: icons this struct created.
                unsafe { DestroyIcon(icon) };
            }
        }
    }
}

/// The image of the `.ico` entry closest to `size`: the exact size, else
/// the smallest larger one, else the largest. `None` for a malformed file.
pub(crate) fn ico_entry(ico: &[u8], size: u32) -> Option<&[u8]> {
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_le_bytes(ico.get(at..at + 2)?.try_into().ok()?))
    };
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(ico.get(at..at + 4)?.try_into().ok()?))
    };
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return None;
    }
    let count = usize::from(u16_at(4)?);
    let mut best: Option<(u32, usize, usize)> = None;
    for i in 0..count {
        let at = 6 + 16 * i;
        let w = match *ico.get(at)? {
            0 => 256,
            w => u32::from(w),
        };
        let len = u32_at(at + 8)? as usize;
        let offset = u32_at(at + 12)? as usize;
        let better = match best {
            None => true,
            Some((b, _, _)) => {
                let fits = w >= size;
                let best_fits = b >= size;
                match (fits, best_fits) {
                    (true, true) => w < b,
                    (true, false) => true,
                    (false, true) => false,
                    (false, false) => w > b,
                }
            }
        };
        if better {
            best = Some((w, offset, len));
        }
    }
    let (_, offset, len) = best?;
    ico.get(offset..offset.checked_add(len)?)
}

fn icon_from_ico(ico: &[u8], size: i32) -> HICON {
    let Some(bits) = ico_entry(ico, size as u32) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `bits` is one icon image (a DIB) from our own `.ico`.
    unsafe {
        CreateIconFromResourceEx(
            bits.as_ptr(),
            bits.len() as u32,
            1,
            0x0003_0000,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
    }
}

fn fill(dst: &mut [u16], text: &str) {
    let max = dst.len().saturating_sub(1);
    let mut n = 0;
    for u in text.encode_utf16().take(max) {
        dst[n] = u;
        n += 1;
    }
    for slot in &mut dst[n..] {
        *slot = 0;
    }
}

/// A modal step, run one at a time.
enum Modal {
    Menu,
    PairCode,
    ConfirmSignOut,
    Error { text: String, retry: Option<Action> },
    Check { text: String, support: String },
}

/// A left click waits one double-click time before it opens the menu, so a
/// double click can run the default item instead. This and the menu's
/// wait for its status read (`MENU_WAIT_MS`) are the only waits with a
/// timeout, and both exist only after a click.
#[derive(Clone, Copy)]
struct PendingClick {
    due: u64,
    x: i32,
    y: i32,
}

struct App {
    hwnd: HWND,
    controller: Controller,
    worker: Worker,
    daemon: Arc<dyn DaemonControl>,
    /// The last `seen()` fed to the controller (it starts as
    /// `NotSupervised`, as the controller does).
    daemon_seen: DaemonSeen,
    icons: Icons,
    use_guid: bool,
    /// One `status` read at a time; a request while one runs sets `again`,
    /// and the running read's result, now stale, is dropped for a new one.
    status_running: bool,
    status_again: bool,
    pending_click: Option<PendingClick>,
    /// When the menu's wait for its status read ends (`GetTickCount64`).
    menu_wait_due: Option<u64>,
    /// The button-up that ends a double click opens nothing.
    skip_next_up: bool,
    menu_at: (i32, i32),
    modals: VecDeque<Modal>,
    in_modal: bool,
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => None,
    })
}

fn app_is_borrowed() -> bool {
    APP.with(|cell| cell.try_borrow_mut().is_err())
}

impl App {
    fn base_data(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        };
        if self.use_guid {
            nid.uFlags |= NIF_GUID;
            nid.guidItem = ICON_GUID;
        }
        nid
    }

    fn icon_data(&self) -> NOTIFYICONDATAW {
        let state = self.controller.state();
        let mut nid = self.base_data();
        nid.uFlags |= NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = if needs_attention(state) {
            self.icons.attention
        } else {
            self.icons.normal
        };
        fill(&mut nid.szTip, &tooltip(state));
        nid
    }

    /// Adds the icon (again, after Explorer restarted).
    fn add_icon(&mut self) {
        let mut ok = self.try_add();
        if !ok && self.use_guid {
            self.use_guid = false;
            ok = self.try_add();
        }
        if ok {
            let mut nid = self.base_data();
            nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            // SAFETY: `nid` is a valid, sized NOTIFYICONDATAW.
            unsafe { Shell_NotifyIconW(NIM_SETVERSION, &nid) };
        }
    }

    fn try_add(&self) -> bool {
        // A leftover icon of a tray that crashed blocks the add.
        let old = self.base_data();
        // SAFETY: valid, sized NOTIFYICONDATAW values.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &old);
            Shell_NotifyIconW(NIM_ADD, &self.icon_data()) != 0
        }
    }

    fn redraw(&mut self) {
        // SAFETY: a valid, sized NOTIFYICONDATAW.
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.icon_data()) } != 0;
        if !ok {
            self.add_icon();
        }
    }

    fn remove_icon(&self) {
        // SAFETY: a valid, sized NOTIFYICONDATAW.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &self.base_data()) };
    }

    fn notify(&self, text: &str) {
        let mut nid = self.base_data();
        nid.uFlags |= NIF_INFO;
        fill(&mut nid.szInfo, text);
        fill(&mut nid.szInfoTitle, copy::APP_NAME);
        nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        nid.hBalloonIcon = self.icons.large;
        // SAFETY: a valid, sized NOTIFYICONDATAW.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    /// Sends a job; when the worker is gone, its failure comes back here.
    fn send(&mut self, job: Job) -> Option<Done> {
        self.worker.send(job)
    }

    fn request_status(&mut self) -> Option<Done> {
        if self.status_running {
            self.status_again = true;
            return None;
        }
        self.status_running = true;
        self.send(Job::Status)
    }

    /// The loop's wait: until the earlier of the pending click and the
    /// menu's status wait, else forever. Both exist only after a click.
    fn click_timeout(&self) -> u32 {
        let due = match (self.pending_click.map(|c| c.due), self.menu_wait_due) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => return INFINITE,
        };
        // SAFETY: no preconditions.
        let now = unsafe { GetTickCount64() };
        due.saturating_sub(now).min(u64::from(u32::MAX - 1)) as u32
    }
}

/// Feeds the controller one event and carries out what it asks.
fn feed(event: Event) {
    let Some(effects) = with_app(|app| app.controller.on(event)) else {
        return;
    };
    for effect in effects {
        apply(effect);
    }
    pump_modals();
}

fn apply(effect: Effect) {
    let done = match effect {
        Effect::ReadStatus => with_app(App::request_status).flatten(),
        Effect::Redraw => {
            with_app(App::redraw);
            None
        }
        Effect::ShowMenu => {
            // Never after a dialog: a menu that would wait behind one is
            // dropped, not shown late.
            let show = with_app(|app| {
                app.menu_wait_due = None;
                !app.in_modal && app.modals.is_empty()
            });
            if show == Some(true) {
                queue(Modal::Menu)
            } else {
                None
            }
        }
        Effect::StartMenuWait => {
            with_app(|app| {
                // SAFETY: no preconditions.
                let now = unsafe { GetTickCount64() };
                app.menu_wait_due = Some(now + MENU_WAIT_MS);
            });
            None
        }
        Effect::Run(action) => with_app(|app| {
            let registry = app.controller.registry().map(str::to_string);
            let job = match action {
                Action::SignIn => Job::SignIn { registry },
                Action::SignOut => Job::SignOut { registry },
                Action::Restart => Job::Restart,
                // The controller never asks for these through `Run`; answer
                // so it is not left busy.
                Action::PairAgain | Action::RunCheck | Action::OpenPortal => {
                    return Some(Done::Action {
                        action,
                        result: ActionResult::not_started(),
                    });
                }
            };
            app.send(job)
        })
        .flatten(),
        Effect::RunPair { code } => with_app(|app| {
            let registry = app.controller.registry().map(str::to_string);
            app.send(Job::Pair { registry, code })
        })
        .flatten(),
        Effect::RunDoctor => with_app(|app| app.send(Job::Doctor)).flatten(),
        Effect::AskPairCode => queue(Modal::PairCode),
        Effect::ConfirmSignOut => queue(Modal::ConfirmSignOut),
        Effect::OpenUrl(url) => {
            dialogs::open_url(&url);
            None
        }
        Effect::Notify { text } => {
            with_app(|app| app.notify(&text));
            None
        }
        Effect::ShowError { text, retry } => queue(Modal::Error { text, retry }),
        Effect::ShowCheck { text, support } => queue(Modal::Check { text, support }),
        Effect::RememberFirstRunShown => {
            remember_first_run_shown();
            None
        }
    };
    if let Some(done) = done {
        on_done(done);
    }
}

fn queue(modal: Modal) -> Option<Done> {
    with_app(|app| app.modals.push_back(modal));
    None
}

/// Runs queued modal steps, one at a time, with the state not borrowed.
fn pump_modals() {
    loop {
        let next = with_app(|app| {
            if app.in_modal {
                return None;
            }
            let modal = app.modals.pop_front()?;
            app.in_modal = true;
            Some(modal)
        })
        .flatten();
        let Some(modal) = next else {
            return;
        };
        let event = run_modal(modal);
        with_app(|app| app.in_modal = false);
        if let Some(event) = event {
            feed(event);
        }
    }
}

/// One modal step. Every dialog answers the controller, also when it is
/// closed or cancelled.
fn run_modal(modal: Modal) -> Option<Event> {
    match modal {
        Modal::Menu => {
            let (hwnd, items, at) = with_app(|app| {
                let items = menu_for(app.controller.state(), app.controller.busy());
                (app.hwnd, items, app.menu_at)
            })?;
            show_menu(hwnd, &items, at).map(Event::Clicked)
        }
        Modal::PairCode => Some(Event::PairCodeEntered(dialogs::ask_pair_code())),
        Modal::ConfirmSignOut => Some(Event::SignOutConfirmed(dialogs::confirm_sign_out())),
        Modal::Error { text, retry } => {
            let again = dialogs::show_error(&text, retry.is_some());
            if again {
                retry.map(Event::Clicked)
            } else {
                None
            }
        }
        Modal::Check { text, support } => {
            dialogs::show_check(&text, &support);
            None
        }
    }
}

/// Menu text: `&` would underline the next letter, so it is doubled.
pub(crate) fn menu_text(text: &str) -> String {
    text.replace('&', "&&")
}

pub(crate) fn menu_id(action: Option<Action>) -> usize {
    match action.and_then(|a| ACTIONS.iter().position(|x| *x == a)) {
        Some(i) => MENU_ID_BASE + i,
        None => 0,
    }
}

pub(crate) fn action_for_id(id: usize) -> Option<Action> {
    ACTIONS.get(id.checked_sub(MENU_ID_BASE)?).copied()
}

fn show_menu(hwnd: HWND, items: &[MenuItem], at: (i32, i32)) -> Option<Action> {
    // SAFETY: the menu is created, shown and destroyed here; strings
    // outlive the calls that read them.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for item in items {
            if item.separator_before {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            }
            let id = menu_id(item.action);
            let flags = if item.enabled && id != 0 {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let text = wide(&menu_text(&item.text));
            AppendMenuW(menu, flags, id, text.as_ptr());
            if item.default && id != 0 {
                SetMenuDefaultItem(menu, id as u32, 0);
            }
        }
        // Without this the menu does not close when the user clicks away.
        SetForegroundWindow(hwnd);
        let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        let cmd = TrackPopupMenuEx(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align,
            at.0,
            at.1,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        action_for_id(cmd as usize)
    }
}

/// Reads the supervisor's view of the daemon and feeds it when it changed,
/// or always when `woken` (the supervisor's waker asked for it). `seen()`
/// runs with the state not borrowed.
fn sync_daemon(woken: bool) {
    let Some((daemon, last)) = with_app(|app| (Arc::clone(&app.daemon), app.daemon_seen)) else {
        return;
    };
    let seen = daemon.seen();
    if !woken && seen == last {
        return;
    }
    with_app(|app| app.daemon_seen = seen);
    feed(Event::DaemonSeen(seen));
}

/// A worker result, then the supervisor's view of the daemon again.
fn on_done(done: Done) {
    on_result(done);
    sync_daemon(false);
}

fn on_result(done: Done) {
    match done {
        Done::Status(status) => {
            let again = with_app(|app| {
                app.status_running = false;
                std::mem::take(&mut app.status_again)
            });
            match again {
                Some(true) => {
                    // A newer read was asked for while this one ran: drop
                    // this result and read again.
                    if let Some(done) = with_app(App::request_status).flatten() {
                        on_done(done);
                    }
                }
                Some(false) => feed(Event::StatusRead(status)),
                None => {}
            }
        }
        Done::Doctor(doctor) => feed(Event::DoctorRead(doctor)),
        Done::Action { action, result } => feed(Event::ActionDone {
            action,
            ok: result.ok,
            message: result.message,
            timed_out: result.timed_out,
        }),
    }
}

/// Opens the menu, unless a dialog is up: then that dialog comes to the
/// front instead, because it is waiting for the user.
fn open_menu(x: i32, y: i32) {
    let busy = with_app(|app| {
        app.pending_click = None;
        if app.in_modal {
            return true;
        }
        app.menu_at = (x, y);
        false
    });
    match busy {
        Some(true) => {
            dialogs::bring_open_dialog_to_front();
        }
        Some(false) => feed(Event::MenuOpening),
        None => {}
    }
}

fn on_tray_message(wparam: WPARAM, lparam: LPARAM) {
    let event = (lparam as u32) & 0xFFFF;
    // NOTIFYICON_VERSION_4: the anchor point is in wParam.
    let x = i32::from((wparam & 0xFFFF) as u16 as i16);
    let y = i32::from(((wparam >> 16) & 0xFFFF) as u16 as i16);
    match event {
        WM_LBUTTONUP => {
            let in_modal = with_app(|app| {
                if std::mem::take(&mut app.skip_next_up) {
                    return None;
                }
                if app.in_modal {
                    return Some(true);
                }
                // SAFETY: no preconditions.
                let now = unsafe { GetTickCount64() };
                // SAFETY: no preconditions.
                let wait = u64::from(unsafe { GetDoubleClickTime() });
                app.pending_click = Some(PendingClick {
                    due: now + wait,
                    x,
                    y,
                });
                Some(false)
            })
            .flatten();
            if in_modal == Some(true) {
                dialogs::bring_open_dialog_to_front();
            }
        }
        WM_LBUTTONDBLCLK => {
            let in_modal = with_app(|app| {
                app.pending_click = None;
                app.skip_next_up = true;
                app.in_modal
            });
            match in_modal {
                Some(true) => {
                    dialogs::bring_open_dialog_to_front();
                }
                Some(false) => feed(Event::DefaultClicked),
                None => {}
            }
        }
        WM_CONTEXTMENU | NIN_KEYSELECT => open_menu(x, y),
        NIN_BALLOONUSERCLICK => feed(Event::NotificationClicked),
        _ => {}
    }
}

fn drain_worker() {
    while let Some(done) = with_app(|app| app.worker.try_take()).flatten() {
        on_done(done);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED.load(Ordering::Relaxed);
    let ours = msg == WM_TRAY
        || msg == WM_DONE
        || msg == WM_DAEMON
        || (taskbar_created != 0 && msg == taskbar_created);
    if ours && app_is_borrowed() {
        // Re-entered from inside a call that holds the state: later.
        // SAFETY: our own window.
        unsafe { PostMessageW(hwnd, msg, wparam, lparam) };
        return 0;
    }
    match msg {
        WM_TRAY => {
            on_tray_message(wparam, lparam);
            0
        }
        WM_DONE => {
            drain_worker();
            0
        }
        WM_DAEMON => {
            sync_daemon(true);
            0
        }
        _ if taskbar_created != 0 && msg == taskbar_created => {
            with_app(App::add_icon);
            0
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                with_app(|app| app.remove_icon());
            }
            0
        }
        WM_DESTROY => {
            with_app(|app| app.remove_icon());
            // SAFETY: no preconditions.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: the default handling for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn first_run_shown() -> bool {
    let key = wide(FIRST_RUN_KEY);
    let value = wide(FIRST_RUN_VALUE);
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated names; `data` holds `size` bytes.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    rc == 0 && data != 0
}

fn remember_first_run_shown() {
    let key = wide(FIRST_RUN_KEY);
    let value = wide(FIRST_RUN_VALUE);
    let data: u32 = 1;
    // SAFETY: NUL-terminated names; `data` is 4 bytes. Creates the key when
    // missing. A failure only means the notice may show once more.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            REG_DWORD,
            (&data as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn create_window() -> Option<HWND> {
    let class = wide("SceneryAgentTray");
    let title = wide(copy::APP_NAME);
    // SAFETY: the class name and title outlive the calls; the window
    // procedure is a valid `extern "system"` function.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return None;
        }
        let name = wide("TaskbarCreated");
        TASKBAR_CREATED.store(RegisterWindowMessageW(name.as_ptr()), Ordering::Relaxed);
        // A hidden top-level window, not a message-only one: only top-level
        // windows get the `TaskbarCreated` broadcast.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        Some(hwnd)
    }
}

/// COM on the UI thread (apartment-threaded), for `ShellExecuteW`: shell
/// extensions it may load need it. Uninitialised on drop when it worked.
struct ComApartment {
    initialised: bool,
}

impl ComApartment {
    fn enter() -> ComApartment {
        // SAFETY: no preconditions; the reserved pointer must be null.
        let hr = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        // S_OK and S_FALSE (already initialised) both need a CoUninitialize;
        // a failure (another apartment model) does not.
        ComApartment {
            initialised: hr >= 0,
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialised {
            // SAFETY: balances the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The tray's life: window, icon, worker, then the message loop until the
/// window is destroyed.
pub(crate) fn run(runner: Runner, daemon: Arc<dyn DaemonControl>) -> i32 {
    // SAFETY: no preconditions; on failure (older Windows) the tray stays
    // DPI-unaware and Windows scales it.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // Without it the browser still opens through most handlers; it is
    // never a reason not to run.
    let _com = ComApartment::enter();
    dialogs::init();
    let Some(hwnd) = create_window() else {
        return 1;
    };
    // No event means no wake on change; the tray still reads the status at
    // start, when the menu opens and after every action.
    let change = scenery_ipc::change_event::ChangeEvent::create().ok();
    let wake_hwnd = hwnd as usize;
    let wake = Box::new(move || {
        // SAFETY: posting to a window is allowed from any thread; a
        // destroyed window only makes it fail.
        unsafe { PostMessageW(wake_hwnd as HWND, WM_DONE, 0, 0) };
    });
    let Ok(worker) = Worker::start(runner, Arc::clone(&daemon), wake) else {
        return 1;
    };
    let app = App {
        hwnd,
        controller: Controller::new(first_run_shown()),
        worker,
        daemon: Arc::clone(&daemon),
        daemon_seen: DaemonSeen::NotSupervised,
        icons: Icons::load(),
        use_guid: true,
        status_running: false,
        status_again: false,
        pending_click: None,
        menu_wait_due: None,
        skip_next_up: false,
        menu_at: (0, 0),
        modals: VecDeque::new(),
        in_modal: false,
    };
    APP.with(|cell| *cell.borrow_mut() = Some(app));
    with_app(App::add_icon);
    daemon.set_waker(Box::new(move || {
        // SAFETY: posting to a window is allowed from any thread; a
        // destroyed window only makes it fail.
        unsafe { PostMessageW(wake_hwnd as HWND, WM_DAEMON, 0, 0) };
    }));
    sync_daemon(false);
    feed(Event::Started);
    let code = message_loop(change.as_ref());
    APP.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            *guard = None;
        }
    });
    code
}

fn message_loop(change: Option<&scenery_ipc::change_event::ChangeEvent>) -> i32 {
    let mut change_handle: Option<HANDLE> = change.map(|c| c.raw_handle() as HANDLE);
    loop {
        // SAFETY: plain data.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: `msg` is valid; all windows of this thread.
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == WM_QUIT {
                return msg.wParam as i32;
            }
            // SAFETY: a message PeekMessageW just filled in.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        fire_due_click();
        fire_due_menu_wait();
        let timeout = with_app(|app| app.click_timeout()).unwrap_or(INFINITE);
        let handles: Vec<HANDLE> = change_handle.into_iter().collect();
        // SAFETY: `handles` holds 0 or 1 open handle (the change event
        // lives as long as `change`). MWMO_INPUTAVAILABLE: a message already
        // in the queue (one a modal loop looked at) wakes the wait too.
        let r = unsafe {
            MsgWaitForMultipleObjectsEx(
                handles.len() as u32,
                handles.as_ptr(),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if !handles.is_empty() && r == WAIT_OBJECT_0 {
            feed(Event::ChangeSignal);
            sync_daemon(false);
        } else if r == WAIT_TIMEOUT {
            fire_due_click();
            fire_due_menu_wait();
        } else if r == WAIT_FAILED {
            // Never spin on a broken handle: stop waiting on it.
            change_handle = None;
        }
    }
}

/// Ends the menu's wait for its status read once it is due.
fn fire_due_menu_wait() {
    let due = with_app(|app| {
        let due = app.menu_wait_due?;
        // SAFETY: no preconditions.
        let now = unsafe { GetTickCount64() };
        if now < due {
            return None;
        }
        app.menu_wait_due = None;
        Some(())
    })
    .flatten();
    if due.is_some() {
        feed(Event::MenuWaitOver);
    }
}

fn fire_due_click() {
    let due = with_app(|app| {
        let click = app.pending_click?;
        // SAFETY: no preconditions.
        let now = unsafe { GetTickCount64() };
        if now < click.due {
            return None;
        }
        app.pending_click = None;
        Some((click.x, click.y))
    })
    .flatten();
    if let Some((x, y)) = due {
        open_menu(x, y);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn ico_has_every_tray_size() {
        for ico in [TRAY_ICO, ATTENTION_ICO] {
            for size in [16u32, 20, 24, 32] {
                let bits = ico_entry(ico, size).unwrap();
                // A 32 bpp DIB: BITMAPINFOHEADER, width, doubled height.
                assert_eq!(u32::from_le_bytes(bits[0..4].try_into().unwrap()), 40);
                assert_eq!(
                    u32::from_le_bytes(bits[4..8].try_into().unwrap()),
                    size,
                    "size {size}"
                );
            }
        }
    }

    #[test]
    fn ico_picks_the_next_larger_then_the_largest() {
        let w = |bits: &[u8]| u32::from_le_bytes(bits[4..8].try_into().unwrap());
        assert_eq!(w(ico_entry(TRAY_ICO, 18).unwrap()), 20);
        assert_eq!(w(ico_entry(TRAY_ICO, 40).unwrap()), 32);
        assert_eq!(w(ico_entry(TRAY_ICO, 8).unwrap()), 16);
        assert!(ico_entry(b"not an icon", 16).is_none());
    }

    #[test]
    fn icons_load_at_every_size() {
        for size in [16, 20, 24, 32, 48] {
            let icon = icon_from_ico(ATTENTION_ICO, size);
            assert!(!icon.is_null(), "size {size}");
            // SAFETY: the icon just made.
            unsafe { DestroyIcon(icon) };
        }
    }

    #[test]
    fn menu_ids_round_trip() {
        for action in ACTIONS {
            assert_eq!(action_for_id(menu_id(Some(action))), Some(action));
        }
        assert_eq!(menu_id(None), 0);
        assert_eq!(action_for_id(0), None);
        assert_eq!(action_for_id(MENU_ID_BASE + ACTIONS.len()), None);
    }

    #[test]
    fn ampersands_are_shown_not_underlined() {
        assert_eq!(
            menu_text("Signed in as a&b@example.com."),
            "Signed in as a&&b@example.com."
        );
    }

    #[test]
    fn fill_truncates_and_terminates() {
        let mut buf = [7u16; 4];
        fill(&mut buf, "abcdef");
        assert_eq!(buf, [97, 98, 99, 0]);
        fill(&mut buf, "");
        assert_eq!(buf, [0, 0, 0, 0]);
    }
}
