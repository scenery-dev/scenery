//! The tray's dialogs (task dialogs, the pairing code box), the clipboard
//! and opening a web page. Every dialog is modal, runs on the UI thread and
//! has no owner window, so it gets its own taskbar button and cannot hide
//! behind the hidden tray window.
//!
//! `TaskDialogIndirect` lives only in version 6 of the common controls,
//! which a process gets through a manifest. This exe has none (no resource
//! compiler), so [`init`] activates, for the UI thread, the common
//! controls 6 activation context that `shell32.dll` carries as manifest
//! resource 124, and looks the function up at run time. If that fails the
//! dialogs fall back to `MessageBoxW`; nothing fails to load.

use std::cell::Cell;
use std::sync::OnceLock;

use windows_sys::core::{BOOL, HRESULT, PCWSTR};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    ActivateActCtx, CreateActCtxW, ACTCTXW,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDN_BUTTON_CLICKED,
    TDN_CREATED, TDN_DESTROYED,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DialogBoxIndirectParamW, EndDialog, GetDlgItem, GetDlgItemTextW, GetWindowLongPtrW,
    GetWindowTextLengthW, MessageBoxW, SendDlgItemMessageW, SetForegroundWindow, SetWindowLongPtrW,
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, DLGTEMPLATE, DS_CENTER, DS_MODALFRAME, DS_SETFONT,
    DS_SETFOREGROUND, ES_AUTOHSCROLL, GWLP_USERDATA, IDCANCEL, IDOK, IDRETRY, MB_ICONWARNING,
    MB_OK, MB_OKCANCEL, MB_RETRYCANCEL, MB_SETFOREGROUND, SW_SHOWNORMAL, WM_COMMAND, WM_DESTROY,
    WM_INITDIALOG, WS_BORDER, WS_CAPTION, WS_CHILD, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::copy;

/// `ACTCTX_FLAG_ASSEMBLY_DIRECTORY_VALID | ACTCTX_FLAG_RESOURCE_NAME_VALID`.
const ACTCTX_FLAGS: u32 = 0x4 | 0x8;
/// The common controls 6 manifest inside `shell32.dll`.
const SHELL32_COMCTL6_MANIFEST: usize = 124;
const CF_UNICODETEXT: u32 = 13;
const EN_CHANGE: u32 = 0x0300;
const S_OK: HRESULT = 0;
/// From a task dialog callback: keep the dialog open.
const S_FALSE: HRESULT = 1;

/// Custom task dialog button ids. Close and Cancel use `IDCANCEL`, which
/// is also what Esc and the title bar's close button give.
const ID_PRIMARY: i32 = 100;

/// Ids in the pairing code dialog.
const ID_EDIT: i32 = 1001;
/// The longest code the box takes, in UTF-16 units.
const PAIR_CODE_MAX: usize = 256;

type TaskDialogIndirectFn =
    unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;

static TASK_DIALOG: OnceLock<Option<TaskDialogIndirectFn>> = OnceLock::new();

thread_local! {
    /// The dialog on screen now, if any, so a click on the tray icon can
    /// bring it to the front instead of opening the menu over it.
    static OPEN_DIALOG: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Turns on common controls 6 for the calling (UI) thread and finds
/// `TaskDialogIndirect`. Call once, on the UI thread, before any dialog.
pub(crate) fn init() {
    TASK_DIALOG.get_or_init(|| {
        // SAFETY: each call gets valid, NUL-terminated buffers that outlive
        // it; the activation context stays active for the thread's life.
        unsafe {
            let system = system_dir()?;
            let mut shell32 = system.clone();
            shell32.extend("\\shell32.dll".encode_utf16());
            shell32.push(0);
            let mut dir = system;
            dir.push(0);
            let ctx = ACTCTXW {
                cbSize: std::mem::size_of::<ACTCTXW>() as u32,
                dwFlags: ACTCTX_FLAGS,
                lpSource: shell32.as_ptr(),
                lpAssemblyDirectory: dir.as_ptr(),
                lpResourceName: SHELL32_COMCTL6_MANIFEST as PCWSTR,
                ..Default::default()
            };
            let handle = CreateActCtxW(&ctx);
            if handle.is_null() || handle as isize == -1 {
                return None;
            }
            let mut cookie = 0usize;
            if ActivateActCtx(handle, &mut cookie) == 0 {
                return None;
            }
            let name = wide("comctl32.dll");
            let module = LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            let f = GetProcAddress(module, c"TaskDialogIndirect".as_ptr().cast())?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                TaskDialogIndirectFn,
            >(f))
        }
    });
}

/// True when the task dialogs are available (common controls 6 loaded).
#[cfg(test)]
fn task_dialogs_available() -> bool {
    matches!(TASK_DIALOG.get(), Some(Some(_)))
}

fn system_dir() -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 260];
    // SAFETY: the buffer holds `buf.len()` units.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    buf.truncate(n);
    Some(buf)
}

/// Brings the open dialog to the front. False when none is open.
pub(crate) fn bring_open_dialog_to_front() -> bool {
    let hwnd = OPEN_DIALOG.with(Cell::get);
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: a window handle; a stale one only makes the call fail.
    unsafe { SetForegroundWindow(hwnd) };
    true
}

/// What a task dialog's callback needs.
struct Callback<'a> {
    /// Text the primary button copies, keeping the dialog open; `None` when
    /// the primary button closes it.
    copy: Option<&'a str>,
}

unsafe extern "system" fn task_dialog_callback(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    _lparam: LPARAM,
    data: isize,
) -> HRESULT {
    match msg as i32 {
        TDN_CREATED => {
            OPEN_DIALOG.with(|d| d.set(hwnd));
            // SAFETY: `hwnd` is the dialog being created.
            unsafe { SetForegroundWindow(hwnd) };
            S_OK
        }
        TDN_DESTROYED => {
            OPEN_DIALOG.with(|d| d.set(std::ptr::null_mut()));
            S_OK
        }
        TDN_BUTTON_CLICKED if wparam as i32 == ID_PRIMARY => {
            // SAFETY: `data` is the `Callback` that outlives the dialog.
            let callback = unsafe { &*(data as *const Callback) };
            match callback.copy {
                Some(text) => {
                    copy_to_clipboard(hwnd, text);
                    S_FALSE
                }
                None => S_OK,
            }
        }
        _ => S_OK,
    }
}

/// One task dialog: the content, a primary button, and Close/Cancel.
/// Returns true when the primary button closed it.
fn task_dialog(
    instruction: Option<&str>,
    content: &str,
    primary: Option<&str>,
    close: &str,
    copy: Option<&str>,
) -> Option<bool> {
    let f = (*TASK_DIALOG.get()?)?;
    let title = wide(copy::APP_NAME);
    let instruction = instruction.map(wide);
    let content = wide(content);
    let primary = primary.map(wide);
    let close = wide(close);
    let mut buttons = Vec::with_capacity(2);
    if let Some(p) = &primary {
        buttons.push(TASKDIALOG_BUTTON {
            nButtonID: ID_PRIMARY,
            pszButtonText: p.as_ptr(),
        });
    }
    buttons.push(TASKDIALOG_BUTTON {
        nButtonID: IDCANCEL,
        pszButtonText: close.as_ptr(),
    });
    let callback = Callback { copy };
    let config = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: title.as_ptr(),
        pszMainInstruction: instruction
            .as_ref()
            .map_or(std::ptr::null(), |i| i.as_ptr()),
        pszContent: content.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: if primary.is_some() {
            ID_PRIMARY
        } else {
            IDCANCEL
        },
        pfCallback: Some(task_dialog_callback),
        lpCallbackData: &callback as *const Callback as isize,
        ..Default::default()
    };
    let mut pressed = 0i32;
    // SAFETY: every pointer in `config` points into locals that outlive
    // the modal call.
    let hr = unsafe {
        f(
            &config,
            &mut pressed,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    OPEN_DIALOG.with(|d| d.set(std::ptr::null_mut()));
    if hr < 0 {
        return None;
    }
    Some(pressed == ID_PRIMARY)
}

fn message_box(text: &str, style: u32) -> i32 {
    let text = wide(text);
    let title = wide(copy::APP_NAME);
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            style | MB_SETFOREGROUND,
        )
    }
}

/// "Sign out of Scenery?" True only for Sign out.
pub(crate) fn confirm_sign_out() -> bool {
    if let Some(yes) = task_dialog(
        Some(copy::SIGN_OUT_TITLE),
        copy::SIGN_OUT_CONFIRM,
        Some(copy::SIGN_OUT_BUTTON),
        copy::PAIR_CANCEL,
        None,
    ) {
        return yes;
    }
    message_box(copy::SIGN_OUT_CONFIRM, MB_OKCANCEL | MB_ICONWARNING) == IDOK
}

/// An action's failure. With `retry`, a Try again button; true when it was
/// pressed.
pub(crate) fn show_error(text: &str, retry: bool) -> bool {
    let primary = retry.then_some(copy::CHECK_TRY_AGAIN);
    if let Some(again) = task_dialog(None, text, primary, copy::CHECK_CLOSE, None) {
        return again;
    }
    let style = if retry { MB_RETRYCANCEL } else { MB_OK };
    message_box(text, style | MB_ICONWARNING) == IDRETRY
}

/// The check result, with Copy for support (keeps the dialog open) and
/// Close.
pub(crate) fn show_check(text: &str, support: &str) {
    let shown = task_dialog(
        None,
        text,
        Some(copy::CHECK_COPY_FOR_SUPPORT),
        copy::CHECK_CLOSE,
        Some(support),
    );
    if shown.is_none() {
        message_box(text, MB_OK);
    }
}

/// Puts `text` on the clipboard as `CF_UNICODETEXT`. False when the
/// clipboard could not be opened (another program holds it).
pub(crate) fn copy_to_clipboard(owner: HWND, text: &str) -> bool {
    let units = wide(text);
    let bytes = units.len() * std::mem::size_of::<u16>();
    // SAFETY: the clipboard is opened and closed here; the memory block is
    // `bytes` long and handed to the clipboard on success, freed otherwise.
    unsafe {
        if OpenClipboard(owner) == 0 {
            return false;
        }
        let mut ok = false;
        if EmptyClipboard() != 0 {
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if !mem.is_null() {
                let dst = GlobalLock(mem) as *mut u16;
                if !dst.is_null() {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
                    GlobalUnlock(mem);
                    ok = !SetClipboardData(CF_UNICODETEXT, mem).is_null();
                }
                if !ok {
                    GlobalFree(mem);
                }
            }
        }
        CloseClipboard();
        ok
    }
}

/// Opens an `http(s)` URL in the default browser. Anything else is
/// refused: the tray opens web pages only.
pub(crate) fn open_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return false;
    }
    let verb = wide("open");
    let file = wide(url);
    // SAFETY: NUL-terminated strings that outlive the call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}

/// What the pairing code dialog hands back.
struct PairState {
    code: Option<String>,
}

/// Asks for the pairing code. `None` when cancelled or closed. The code is
/// never logged; the dialog's text buffer is zeroed after reading.
pub(crate) fn ask_pair_code() -> Option<String> {
    let template = pair_template();
    let mut state = PairState { code: None };
    // SAFETY: the template is DWORD aligned (a `Vec<u32>`) and complete;
    // `state` outlives the modal call that uses it.
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(std::ptr::null()),
            template.as_ptr() as *const DLGTEMPLATE,
            std::ptr::null_mut(),
            Some(pair_dialog_proc),
            &mut state as *mut PairState as LPARAM,
        )
    };
    OPEN_DIALOG.with(|d| d.set(std::ptr::null_mut()));
    if result != 1 {
        return None;
    }
    state.code
}

unsafe extern "system" fn pair_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY (whole function): `hwnd` is this dialog; GWLP_USERDATA holds
    // the `PairState` pointer set at WM_INITDIALOG, which outlives the
    // dialog.
    unsafe {
        match msg {
            WM_INITDIALOG => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, lparam);
                OPEN_DIALOG.with(|d| d.set(hwnd));
                SendDlgItemMessageW(hwnd, ID_EDIT, EM_LIMITTEXT, PAIR_CODE_MAX, 0);
                EnableWindow(GetDlgItem(hwnd, IDOK), 0);
                SetForegroundWindow(hwnd);
                // Focus goes to the first tab stop: the code field.
                1
            }
            WM_COMMAND => {
                let id = (wparam & 0xFFFF) as i32;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                if id == ID_EDIT && code == EN_CHANGE {
                    let filled = GetWindowTextLengthW(GetDlgItem(hwnd, ID_EDIT)) > 0;
                    EnableWindow(GetDlgItem(hwnd, IDOK), filled.into());
                    return 1;
                }
                if id == IDOK {
                    let mut buf = [0u16; PAIR_CODE_MAX + 1];
                    let n =
                        GetDlgItemTextW(hwnd, ID_EDIT, buf.as_mut_ptr(), buf.len() as i32) as usize;
                    let text = String::from_utf16_lossy(&buf[..n.min(PAIR_CODE_MAX)]);
                    buf.iter_mut().for_each(|u| *u = 0);
                    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PairState;
                    if let Some(state) = state.as_mut() {
                        state.code = Some(text);
                    }
                    EndDialog(hwnd, 1);
                    return 1;
                }
                if id == IDCANCEL {
                    EndDialog(hwnd, 0);
                    return 1;
                }
                0
            }
            WM_DESTROY => {
                OPEN_DIALOG.with(|d| d.set(std::ptr::null_mut()));
                0
            }
            _ => 0,
        }
    }
}

const EM_LIMITTEXT: u32 = 0x00C5;
const SS_LEFT: u32 = 0;
const CLASS_BUTTON: u16 = 0x0080;
const CLASS_EDIT: u16 = 0x0081;
const CLASS_STATIC: u16 = 0x0082;
const ID_STATIC: u16 = 0xFFFF;

/// One control in a dialog template, in dialog units.
struct Item<'a> {
    style: u32,
    x: i16,
    y: i16,
    cx: i16,
    cy: i16,
    id: u16,
    class: u16,
    text: &'a str,
}

/// The pairing code dialog as an in-memory `DLGTEMPLATE`: a hint, the
/// label, the code field and Pair / Cancel. Returned as `u32`s so the
/// template is DWORD aligned, as `DialogBoxIndirectParamW` requires.
pub(crate) fn pair_template() -> Vec<u32> {
    let child = WS_CHILD | WS_VISIBLE;
    let items = [
        Item {
            style: child | SS_LEFT,
            x: 7,
            y: 7,
            cx: 206,
            cy: 18,
            id: ID_STATIC,
            class: CLASS_STATIC,
            text: copy::PAIR_HINT,
        },
        Item {
            style: child | SS_LEFT,
            x: 7,
            y: 28,
            cx: 206,
            cy: 9,
            id: ID_STATIC,
            class: CLASS_STATIC,
            text: copy::PAIR_LABEL,
        },
        Item {
            style: child | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            x: 7,
            y: 39,
            cx: 206,
            cy: 14,
            id: ID_EDIT as u16,
            class: CLASS_EDIT,
            text: "",
        },
        Item {
            style: child | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            x: 109,
            y: 61,
            cx: 50,
            cy: 14,
            id: IDOK as u16,
            class: CLASS_BUTTON,
            text: copy::PAIR_BUTTON,
        },
        Item {
            style: child | WS_TABSTOP | BS_PUSHBUTTON as u32,
            x: 163,
            y: 61,
            cx: 50,
            cy: 14,
            id: IDCANCEL as u16,
            class: CLASS_BUTTON,
            text: copy::PAIR_CANCEL,
        },
    ];
    let style = WS_POPUP
        | WS_CAPTION
        | WS_SYSMENU
        | (DS_MODALFRAME | DS_SETFONT | DS_CENTER | DS_SETFOREGROUND) as u32;
    let mut w: Vec<u16> = Vec::new();
    push_u32(&mut w, style);
    push_u32(&mut w, 0); // extended style
    w.push(items.len() as u16);
    for v in [0i16, 0, 220, 82] {
        w.push(v as u16);
    }
    w.push(0); // no menu
    w.push(0); // the standard dialog class
    push_text(&mut w, copy::PAIR_TITLE);
    w.push(9); // point size
    push_text(&mut w, "Segoe UI");
    for item in &items {
        if w.len() % 2 == 1 {
            w.push(0);
        }
        push_u32(&mut w, item.style);
        push_u32(&mut w, 0);
        for v in [item.x, item.y, item.cx, item.cy] {
            w.push(v as u16);
        }
        w.push(item.id);
        w.push(0xFFFF);
        w.push(item.class);
        push_text(&mut w, item.text);
        w.push(0); // no creation data
    }
    if w.len() % 2 == 1 {
        w.push(0);
    }
    w.chunks(2)
        .map(|pair| u32::from(pair[0]) | (u32::from(pair[1]) << 16))
        .collect()
}

fn push_u32(w: &mut Vec<u16>, v: u32) {
    w.push((v & 0xFFFF) as u16);
    w.push((v >> 16) as u16);
}

fn push_text(w: &mut Vec<u16>, s: &str) {
    w.extend(s.encode_utf16());
    w.push(0);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn task_dialogs_load_without_a_manifest() {
        init();
        assert!(task_dialogs_available(), "TaskDialogIndirect not found");
    }

    #[test]
    fn pair_template_is_whole_and_aligned() {
        let t = pair_template();
        // Little-endian u16 view, as Windows reads it.
        let w: Vec<u16> = t
            .iter()
            .flat_map(|v| [(*v & 0xFFFF) as u16, (*v >> 16) as u16])
            .collect();
        let style = u32::from(w[0]) | (u32::from(w[1]) << 16);
        assert_ne!(style & DS_SETFONT as u32, 0);
        assert_eq!(w[4], 5, "five controls");
        let title: Vec<u16> = copy::PAIR_TITLE.encode_utf16().collect();
        assert_eq!(&w[11..11 + title.len()], &title[..]);
    }

    #[test]
    fn only_web_pages_open() {
        assert!(!open_url("file:///C:/Windows/System32/calc.exe"));
        assert!(!open_url("C:\\Windows\\System32\\calc.exe"));
    }
}
