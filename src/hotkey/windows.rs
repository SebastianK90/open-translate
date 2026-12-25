//! Ctrl+C+C through the clipboard listener API or another shortcut through RegisterHotKey:
//! no system-wide keyboard hook.
use super::{DoubleClipboard, IN_USE, Shortcut, failed};
use std::{
    sync::{Mutex, OnceLock, mpsc},
    time::Instant,
};
use tokio::sync::watch;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{
        DataExchange::{
            AddClipboardFormatListener, GetClipboardOwner, RemoveClipboardFormatListener,
        },
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
            RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
        },
        WindowsAndMessaging::*,
    },
};

/// What to translate: the clipboard after Ctrl+C+C, or the selection for another shortcut.
#[derive(Clone, Copy)]
enum Trigger {
    Clipboard,
    Selection,
}
static STATE: OnceLock<Mutex<(DoubleClipboard, mpsc::SyncSender<Trigger>)>> = OnceLock::new();
const HOTKEY_ID: i32 = 1;
const NO_LISTENER: &str = "The Windows clipboard listener could not be registered.";
const SETTING_CHANGED: u32 = WM_APP;

/// Ctrl+C+C is the default and only listened for without another shortcut.
/// Must run on the window's thread, which owns the registration.
fn register(app: &tauri::AppHandle, hwnd: HWND, ms: u64, shortcut: Option<&Shortcut>) {
    unsafe {
        UnregisterHotKey(hwnd, HOTKEY_ID);
        RemoveClipboardFormatListener(hwnd);
    }
    let Some(shortcut) = shortcut else {
        return if unsafe { AddClipboardFormatListener(hwnd) } == 0 {
            failed(app, NO_LISTENER);
        } else {
            crate::ui::set_hotkey_status(app, &format!("Ctrl+C+C · {ms} ms (Windows)"));
        };
    };
    let mut modifiers = MOD_NOREPEAT;
    for (held, modifier) in [
        (shortcut.ctrl, MOD_CONTROL),
        (shortcut.alt, MOD_ALT),
        (shortcut.shift, MOD_SHIFT),
        (shortcut.logo, MOD_WIN),
    ] {
        if held {
            modifiers |= modifier;
        }
    }
    if unsafe { RegisterHotKey(hwnd, HOTKEY_ID, modifiers, shortcut.virtual_key()) } == 0 {
        failed(app, IN_USE);
    } else {
        crate::ui::set_hotkey_status(app, &format!("Shortcut active: {shortcut}"));
    }
}

/// Ctrl alone is held and the new clipboard content does not come from this app.
fn ctrl_copy_by_other_app() -> bool {
    let down = |key: u16| unsafe { GetAsyncKeyState(key as i32) } < 0;
    if !down(VK_CONTROL) || [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(down) {
        return false;
    }
    let owner = unsafe { GetClipboardOwner() };
    let mut process = 0;
    if !owner.is_null() {
        unsafe { GetWindowThreadProcessId(owner, &mut process) };
    }
    process != std::process::id()
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        if let Some(state) = STATE.get()
            && let Ok(mut state) = state.lock()
            && state.0.update(ctrl_copy_by_other_app(), Instant::now())
        {
            let _ = state.1.try_send(Trigger::Clipboard);
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

pub fn start(app: tauri::AppHandle, ms: u64, mut setting: watch::Receiver<Option<Shortcut>>) {
    let (tx, rx) = mpsc::sync_channel(1);
    let _ = STATE.set(Mutex::new((DoubleClipboard::new(ms), tx.clone())));
    let status_app = app.clone();
    std::thread::spawn(move || {
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = windows_sys::w!("OpenTranslateClipboardListener");
        let mut description: WNDCLASSW = unsafe { std::mem::zeroed() };
        description.lpfnWndProc = Some(window_proc);
        description.hInstance = instance;
        description.lpszClassName = class;
        // A message-only window: invisible, never in the taskbar or Alt+Tab.
        let hwnd = unsafe {
            RegisterClassW(&description);
            CreateWindowExW(
                0,
                class,
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return failed(&status_app, NO_LISTENER);
        }
        let shortcut = setting.borrow_and_update().clone();
        register(&status_app, hwnd, ms, shortcut.as_ref());
        let mut changes = setting.clone();
        let window = hwnd as isize;
        tauri::async_runtime::spawn(async move {
            while changes.changed().await.is_ok() {
                unsafe { PostMessageW(window as HWND, SETTING_CHANGED, 0, 0) };
            }
        });
        let mut message: MSG = unsafe { std::mem::zeroed() };
        while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
            match message.message {
                WM_HOTKEY => {
                    let _ = tx.try_send(Trigger::Selection);
                }
                SETTING_CHANGED => {
                    let shortcut = setting.borrow().clone();
                    register(&status_app, hwnd, ms, shortcut.as_ref());
                }
                _ => unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                },
            }
        }
    });
    std::thread::spawn(move || {
        while let Ok(trigger) = rx.recv() {
            match trigger {
                // Leave the original copy shortcut untouched and allow its clipboard write.
                Trigger::Clipboard => crate::ui::quick_from_clipboard(app.clone()),
                Trigger::Selection => crate::ui::quick_from_selection(app.clone()),
            }
        }
    });
}
