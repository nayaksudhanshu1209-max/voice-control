use serde::Deserialize;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW, GetWindowTextW,
    GetWindowThreadProcessId, GUITHREADINFO, GWL_STYLE,
};

const ES_PASSWORD: i32 = 0x0020;

#[derive(Debug, Deserialize, Default)]
pub struct Blocklist {
    #[serde(default)]
    pub processes: Vec<String>,
    #[serde(default)]
    pub title_keywords: Vec<String>,
}

pub fn load_blocklist(path: &Path) -> Blocklist {
    fs::read_to_string(path)
        .ok()
        .and_then(|txt| serde_json::from_str::<Blocklist>(&txt).ok())
        .unwrap_or_default()
}

pub fn is_safe_to_listen(blocklist: &Blocklist) -> Result<(), String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return Ok(());
        }

        // 1. Check elevated / admin process & process blocklist
        let mut pid: u32 = 0;
        let thread_id = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            check_process_security(pid, blocklist)?;
        }

        // 2. Check window title against sensitive keywords
        let title = get_window_title(hwnd).to_lowercase();
        for kw in &blocklist.title_keywords {
            if !kw.is_empty() && title.contains(&kw.to_lowercase()) {
                return Err(format!("Blocked sensitive window title: '{kw}'"));
            }
        }

        // 3. Check classic Win32 password box (ES_PASSWORD)
        if thread_id != 0 {
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(thread_id, &mut gui).is_ok() && !gui.hwndFocus.is_invalid() {
                let style = GetWindowLongW(gui.hwndFocus, GWL_STYLE);
                if (style & ES_PASSWORD) != 0 {
                    return Err("Blocked Win32 password field".into());
                }
            }
        }

        // 4. Check modern browser / UWP / WinUI password box via UI Automation
        if let Ok(uia) =
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        {
            if let Ok(focused) = uia.GetFocusedElement() {
                if let Ok(is_pwd) = focused.CurrentIsPassword() {
                    if is_pwd.as_bool() {
                        return Err("Blocked UI Automation password field".into());
                    }
                }
            }
        }
    }
    Ok(())
}

unsafe fn check_process_security(pid: u32, blocklist: &Blocklist) -> Result<(), String> {
    let proc_handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
        Ok(h) => h,
        // Access denied usually means an elevated/admin or system-protected window
        Err(_) => return Err("Blocked elevated or protected process".into()),
    };

    let result = (|| -> Result<(), String> {
        // Check elevation token
        let mut token = HANDLE::default();
        if OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token).is_ok() {
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut _ as *mut c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            );
            let _ = CloseHandle(token);
            if ok.is_ok() && elevation.TokenIsElevated != 0 {
                return Err("Blocked Administrator window".into());
            }
        }

        // Check executable name against blocklist
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
        {
            let full_path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
            let exe_name = full_path.rsplit('\\').next().unwrap_or("");
            for blocked in &blocklist.processes {
                if exe_name == blocked.to_lowercase() {
                    return Err(format!("Blocked process: '{exe_name}'"));
                }
            }
        }
        Ok(())
    })();

    let _ = CloseHandle(proc_handle);
    result
}

unsafe fn get_window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = GetWindowTextW(hwnd, &mut buf);
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}