//! Hides the pet while a fullscreen app (a game, slides, full-screen video) is in front.
//! Windows reports that state through SHQueryUserNotificationState. It is checked once at start,
//! on every foreground change, and when the foreground window itself moves or resizes (F11
//! fullscreen does not change the foreground). The resize hook follows the foreground process
//! only, so mouse moves and other apps' windows never wake Buddy.
use std::sync::{
    atomic::{AtomicBool, AtomicIsize, Ordering},
    OnceLock,
};
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK},
        Shell::SHQueryUserNotificationState,
        WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
        },
    },
};

static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
static HIDDEN: AtomicBool = AtomicBool::new(false);
/// The location hook for the current foreground process, replaced on each foreground change.
static LOCATION_HOOK: AtomicIsize = AtomicIsize::new(0);

/// QUNS_BUSY (2, borderless fullscreen such as F11 video), QUNS_RUNNING_D3D_FULL_SCREEN (3) and
/// QUNS_PRESENTATION_MODE (4) mean the user should not see a pet on top.
pub fn hide_for(state: i32) -> bool {
    matches!(state, 2..=4)
}

/// Must run on a thread with a message loop (Tauri's main thread during setup).
pub fn install(app: tauri::AppHandle) {
    if APP.set(app).is_err() {
        return;
    }
    unsafe {
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(changed), 0, 0, WINEVENT_OUTOFCONTEXT);
        follow(GetForegroundWindow());
        check();
    }
}

/// Re-hooks location changes for the process that owns `window`.
unsafe fn follow(window: HWND) {
    let mut process = 0u32;
    GetWindowThreadProcessId(window, Some(&mut process));
    let old = LOCATION_HOOK.swap(0, Ordering::SeqCst);
    if old != 0 {
        let _ = UnhookWinEvent(HWINEVENTHOOK(old as _));
    }
    if process != 0 {
        let hook = SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(changed), process, 0, WINEVENT_OUTOFCONTEXT);
        LOCATION_HOOK.store(hook.0 as isize, Ordering::SeqCst);
    }
}

unsafe fn check() {
    let Ok(state) = SHQueryUserNotificationState() else { return };
    let hide = hide_for(state.0);
    if HIDDEN.swap(hide, Ordering::SeqCst) != hide {
        if let Some(app) = APP.get() {
            crate::pet::set_fullscreen(app, hide);
        }
    }
}

/// During focus, a blocked app that comes to the front is minimized and the pet nudges.
pub fn enforce_focus(hwnd: HWND) {
    if !crate::focus::active() {
        return;
    }
    let Some(exe) = crate::focus::window_exe(hwnd) else { return };
    if crate::focus::minimize_for(&exe) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE);
        }
        if let Some(app) = APP.get() {
            crate::pet::cue(app, crate::pet_art::Cue::AgentAttention);
        }
    }
}
unsafe extern "system" fn changed(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
    if event == EVENT_SYSTEM_FOREGROUND {
        follow(hwnd);
        enforce_focus(hwnd);
    } else if object != OBJID_WINDOW.0 || child != 0 || hwnd != GetForegroundWindow() {
        // Carets, cursors and child windows of the foreground app move constantly; only its frame counts.
        return;
    }
    check();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fullscreen_states_hide_the_pet() {
        assert!(hide_for(2) && hide_for(3) && hide_for(4));
        assert!(!hide_for(1) && !hide_for(5) && !hide_for(0));
    }
}
