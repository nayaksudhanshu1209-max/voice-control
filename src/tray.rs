use crate::app_dir;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, PostQuitMessage,
    SetClassLongPtrW, SetForegroundWindow, TrackPopupMenu, GCLP_HICON, GCLP_HICONSM,
    IDI_APPLICATION, MF_SEPARATOR, MF_STRING, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU, WM_RBUTTONUP,
};

pub const WM_APP_TRAY: u32 = WM_APP + 10;

const TRAY_ICON_ID: u32 = 1;
const CMD_OPEN_FOLDER: usize = 1001;
const CMD_OPEN_LOG: usize = 1002;
const CMD_EXIT: usize = 1003;

pub fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        // Resource ID 1 is embedded by build.rs via winres
        let icon = LoadIconW(hinstance, PCWSTR(1 as *const u16))
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());

        // Also attach the embedded icon to the window class
        SetClassLongPtrW(hwnd, GCLP_HICON, icon.0 as isize);
        SetClassLongPtrW(hwnd, GCLP_HICONSM, icon.0 as isize);

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: icon,
            ..Default::default()
        };

        let tip: Vec<u16> = "Voice Control — Hold Ctrl to speak"
            .encode_utf16()
            .collect();
        let len = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..len].copy_from_slice(&tip[..len]);

        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

pub fn handle_tray_event(hwnd: HWND, lparam: LPARAM) {
    let event = (lparam.0 as u32) & 0xFFFF;
    if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_FOLDER, w!("Open Config Folder"));
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_LOG, w!("Open Log File"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("Exit Voice Control"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

pub fn handle_menu_command(wparam: WPARAM) {
    let cmd_id = (wparam.0 & 0xFFFF) as usize;
    match cmd_id {
        CMD_OPEN_FOLDER => open_path(&app_dir()),
        CMD_OPEN_LOG => open_path(&app_dir().join("voice_control.log")),
        CMD_EXIT => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

fn open_path(path: &std::path::Path) {
    let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    wide.push(0);
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}