use crate::overlay::{WM_APP_CTRL_CANCEL, WM_APP_CTRL_DOWN, WM_APP_CTRL_UP};
use crate::set_breadcrumb;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LCONTROL, VK_MENU, VK_RCONTROL, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, PostQuitMessage, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
    KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static CTRL_HELD: AtomicBool = AtomicBool::new(false);
static OTHER_KEY_PRESSED: AtomicBool = AtomicBool::new(false);

pub fn is_ctrl_held_cleanly() -> bool {
    CTRL_HELD.load(Ordering::SeqCst) && !OTHER_KEY_PRESSED.load(Ordering::SeqCst)
}

pub fn install_hook(overlay_hwnd: HWND) -> windows::core::Result<HHOOK> {
    OVERLAY_HWND.store(overlay_hwnd.0 as isize, Ordering::SeqCst);
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(keyboard_proc),
            HINSTANCE::from(hmod),
            0,
        )
    }
}

pub fn remove_hook(hook: HHOOK) {
    unsafe {
        let _ = UnhookWindowsHookEx(hook);
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    set_breadcrumb(10, wparam.0 as u32);
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let msg = wparam.0 as u32;
        let vk = kb.vkCode;
        let is_ctrl = vk == VK_LCONTROL.0 as u32 || vk == VK_RCONTROL.0 as u32;
        let hwnd = HWND(OVERLAY_HWND.load(Ordering::SeqCst) as *mut _);

        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if is_ctrl {
                    if !CTRL_HELD.swap(true, Ordering::SeqCst) {
                        OTHER_KEY_PRESSED.store(false, Ordering::SeqCst);
                        set_breadcrumb(11, vk);
                        let _ = PostMessageW(hwnd, WM_APP_CTRL_DOWN, WPARAM(0), LPARAM(0));
                    }
                } else if CTRL_HELD.load(Ordering::SeqCst) {
                    OTHER_KEY_PRESSED.store(true, Ordering::SeqCst);
                    set_breadcrumb(12, vk);
                    let _ = PostMessageW(hwnd, WM_APP_CTRL_CANCEL, WPARAM(0), LPARAM(0));

                    let shift_down = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                    let alt_down = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                    if vk == 'Q' as u32 && shift_down && alt_down {
                        PostQuitMessage(0);
                    }
                }
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if is_ctrl && CTRL_HELD.swap(false, Ordering::SeqCst) {
                    OTHER_KEY_PRESSED.store(false, Ordering::SeqCst);
                    set_breadcrumb(13, vk);
                    let _ = PostMessageW(hwnd, WM_APP_CTRL_UP, WPARAM(0), LPARAM(0));
                }
            }
            _ => {}
        }
    }
    set_breadcrumb(14, wparam.0 as u32);
    CallNextHookEx(None, code, wparam, lparam)
}