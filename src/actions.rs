use crate::log_msg;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_ADD,
    VK_CONTROL, VK_DOWN, VK_END, VK_F11, VK_F4, VK_F5, VK_HOME, VK_LEFT, VK_LWIN,
    VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MENU, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SUBTRACT, VK_TAB, VK_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetForegroundWindow, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageTimeoutW, SendMessageW,
    ShowWindow, HWND_BROADCAST, SMTO_ABORTIFHUNG, SW_MAXIMIZE, SW_MINIMIZE, SW_SHOWNORMAL,
    WM_CLOSE, WM_COMMAND, WM_SETTINGCHANGE,
};

#[derive(Debug, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_threshold")]
    pub hold_threshold_ms: u32,
    #[serde(default = "default_true")]
    pub hybrid_microsoft_online: bool,
    #[serde(default)]
    pub aliases: HashMap<String, String>,
    #[serde(default)]
    pub custom_commands: Vec<CustomCommand>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct CustomCommand {
    pub phrase: String,
    pub action: String,
    pub target: String,
}

fn default_threshold() -> u32 {
    300
}
fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hold_threshold_ms: 300,
            hybrid_microsoft_online: true,
            aliases: HashMap::new(),
            custom_commands: Vec::new(),
        }
    }
}

pub fn load_config(path: &Path) -> AppConfig {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<AppConfig>(&s).ok())
        .unwrap_or_default()
}

pub fn build_app_index() -> HashMap<String, PathBuf> {
    let mut index = HashMap::new();
    let mut roots = vec![PathBuf::from(
        r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs",
    )];
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    for root in roots {
        scan_lnk_dir(&root, &mut index);
    }
    index
}

fn scan_lnk_dir(dir: &Path, index: &mut HashMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_lnk_dir(&path, index);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false)
        {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                index.entry(stem.to_lowercase()).or_insert(path);
            }
        }
    }
}

pub fn execute_command(raw: &str, config: &AppConfig, app_index: &HashMap<String, PathBuf>) {
    let cleaned = raw
        .trim()
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | '?'))
        .trim();
    let cmd = cleaned.to_lowercase();
    if cmd.is_empty() {
        return;
    }

    // 1. User custom commands from commands.json
    for custom in &config.custom_commands {
        if cmd == custom.phrase.to_lowercase() {
            match custom.action.as_str() {
                "url" | "open" => open_target(&custom.target),
                "hotkey" => send_hotkey_string(&custom.target),
                "type" => type_unicode(&custom.target),
                _ => {}
            }
            return;
        }
    }

    // 2. Direct typing into focused box (preserves original capitalization)
    if let Some(rest) = strip_prefix_ci(cleaned, "type ") {
        type_unicode(rest);
        return;
    }

    // 3. System toggles: Dark Mode, Light Mode, Desktop Icons
    if matches!(
        cmd.as_str(),
        "turn on dark mode" | "enable dark mode" | "dark mode" | "dark mode on"
    ) {
        set_dark_mode(true);
        return;
    }
    if matches!(
        cmd.as_str(),
        "turn on light mode"
            | "turn off dark mode"
            | "disable dark mode"
            | "light mode"
            | "dark mode off"
    ) {
        set_dark_mode(false);
        return;
    }
    if matches!(
        cmd.as_str(),
        "show desktop icons" | "hide desktop icons" | "toggle desktop icons"
    ) {
        toggle_desktop_icons();
        return;
    }
    if matches!(cmd.as_str(), "show desktop" | "minimize all") {
        send_combo(&[VK_LWIN.0, 'D' as u16]);
        return;
    }

    // 4. Scrolling & Page Navigation
    match cmd.as_str() {
        "scroll down" => {
            scroll_wheel(-4);
            return;
        }
        "scroll up" => {
            scroll_wheel(4);
            return;
        }
        "scroll top" | "go to top" => {
            send_key(VK_HOME.0);
            return;
        }
        "scroll bottom" | "go to bottom" => {
            send_key(VK_END.0);
            return;
        }
        "press enter" | "enter" => {
            send_key(VK_RETURN.0);
            return;
        }
        "arrow up" => {
            send_key(VK_UP.0);
            return;
        }
        "arrow down" => {
            send_key(VK_DOWN.0);
            return;
        }
        _ => {}
    }

    // 5. Browser & Window Shortcuts
    match cmd.as_str() {
        "close tab" => {
            send_combo(&[VK_CONTROL.0, 'W' as u16]);
            return;
        }
        "new tab" => {
            send_combo(&[VK_CONTROL.0, 'T' as u16]);
            return;
        }
        "reopen tab" | "reopen closed tab" => {
            send_combo(&[VK_CONTROL.0, VK_SHIFT.0, 'T' as u16]);
            return;
        }
        "open downloads" | "downloads" => {
            send_combo(&[VK_CONTROL.0, 'J' as u16]);
            return;
        }
        "open history" | "history" => {
            send_combo(&[VK_CONTROL.0, 'H' as u16]);
            return;
        }
        "next tab" => {
            send_combo(&[VK_CONTROL.0, VK_TAB.0]);
            return;
        }
        "previous tab" | "last tab" => {
            send_combo(&[VK_CONTROL.0, VK_SHIFT.0, VK_TAB.0]);
            return;
        }
        "refresh" | "reload" | "refresh page" => {
            send_key(VK_F5.0);
            return;
        }
        "go back" | "back" => {
            send_combo(&[VK_MENU.0, VK_LEFT.0]);
            return;
        }
        "go forward" | "forward" => {
            send_combo(&[VK_MENU.0, VK_RIGHT.0]);
            return;
        }
        "zoom in" => {
            send_combo(&[VK_CONTROL.0, VK_ADD.0]);
            return;
        }
        "zoom out" => {
            send_combo(&[VK_CONTROL.0, VK_SUBTRACT.0]);
            return;
        }
        "fullscreen" | "full screen" => {
            send_key(VK_F11.0);
            return;
        }
        "close window" => {
            send_combo(&[VK_MENU.0, VK_F4.0]);
            return;
        }
        "minimize" | "minimize window" => {
            unsafe {
                let hwnd = GetForegroundWindow();
                if !hwnd.is_invalid() {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
            }
            return;
        }
        "maximize" | "maximize window" => {
            unsafe {
                let hwnd = GetForegroundWindow();
                if !hwnd.is_invalid() {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            return;
        }
        _ => {}
    }

    // Open tab 1..9
    if let Some(tab_str) = cmd
        .strip_prefix("open tab ")
        .or_else(|| cmd.strip_prefix("switch to tab "))
        .or_else(|| cmd.strip_prefix("tab "))
    {
        if let Some(digit) = parse_tab_digit(tab_str.trim()) {
            send_combo(&[VK_CONTROL.0, (b'0' + digit) as u16]);
            return;
        }
    }

    // 6. Media & Volume Keys
    match cmd.as_str() {
        "pause" | "play" | "play pause" => {
            send_key(VK_MEDIA_PLAY_PAUSE.0);
            return;
        }
        "next track" | "next song" => {
            send_key(VK_MEDIA_NEXT_TRACK.0);
            return;
        }
        "previous track" | "previous song" => {
            send_key(VK_MEDIA_PREV_TRACK.0);
            return;
        }
        "mute" | "unmute" | "mute volume" => {
            send_key(VK_VOLUME_MUTE.0);
            return;
        }
        "volume up" => {
            for _ in 0..3 {
                send_key(VK_VOLUME_UP.0);
            }
            return;
        }
        "volume down" => {
            for _ in 0..3 {
                send_key(VK_VOLUME_DOWN.0);
            }
            return;
        }
        _ => {}
    }

    // 7. Google, YouTube, YT Music, Spotify Dynamic Searches
    if let Some(q) = cmd
        .strip_prefix("search ")
        .and_then(|s| s.strip_suffix(" on google"))
        .or_else(|| cmd.strip_prefix("google "))
    {
        open_target(&format!("https://www.google.com/search?q={}", url_encode(q)));
        return;
    }

    if let Some(q) = cmd
        .strip_prefix("play ")
        .or_else(|| cmd.strip_prefix("search "))
        .and_then(|s| s.strip_suffix(" on youtube"))
    {
        open_target(&format!(
            "https://www.youtube.com/results?search_query={}",
            url_encode(q)
        ));
        return;
    }

    if let Some(ch) = cmd
        .strip_prefix("open ")
        .and_then(|s| s.strip_suffix(" on youtube"))
    {
        open_target(&format!(
            "https://www.youtube.com/results?search_query={}&sp=EgIQAg%3D%3D",
            url_encode(ch)
        ));
        return;
    }

    if let Some(q) = cmd
        .strip_prefix("play ")
        .or_else(|| cmd.strip_prefix("search "))
        .and_then(|s| {
            s.strip_suffix(" on yt music")
                .or_else(|| s.strip_suffix(" on youtube music"))
        })
    {
        open_target(&format!(
            "https://music.youtube.com/search?q={}",
            url_encode(q)
        ));
        return;
    }

    if let Some(q) = cmd
        .strip_prefix("play ")
        .or_else(|| cmd.strip_prefix("search "))
        .and_then(|s| s.strip_suffix(" on spotify"))
    {
        open_target(&format!("spotify:search:{}", url_encode(q)));
        return;
    }

    // 8. Windows Settings ("open wifi on settings" / "open bluetooth settings")
    if let Some(setting) = cmd
        .strip_prefix("open ")
        .and_then(|s| {
            s.strip_suffix(" on settings")
                .or_else(|| s.strip_suffix(" on setting"))
                .or_else(|| s.strip_suffix(" in settings"))
                .or_else(|| s.strip_suffix(" settings"))
        })
    {
        if let Some(uri) = map_windows_setting(setting.trim()) {
            open_target(uri);
            return;
        }
    }

    // 9. Close {app}
    if let Some(app_name) = cmd.strip_prefix("close ") {
        close_app_by_name(app_name.trim());
        return;
    }

    // 10. Open {app / website}
    if let Some(target) = cmd.strip_prefix("open ") {
        open_app_or_alias(target.trim(), config, app_index);
        return;
    }

    log_msg(&format!("No matching command for: \"{cmd}\""));
}

fn open_app_or_alias(target: &str, config: &AppConfig, app_index: &HashMap<String, PathBuf>) {
    // A. User aliases in commands.json
    if let Some(val) = config.aliases.get(target) {
        open_target(val);
        return;
    }

    // B. Built-in Windows & common apps
    let builtin = match target {
        "settings" | "setting" => Some("ms-settings:"),
        "notepad" => Some("notepad.exe"),
        "calculator" | "calc" => Some("calc.exe"),
        "paint" => Some("mspaint.exe"),
        "file explorer" | "file manager" | "explorer" | "files" => Some("explorer.exe"),
        "store" | "microsoft store" => Some("ms-windows-store:"),
        "photos" => Some("ms-photos:"),
        "camera" => Some("microsoft.windows.camera:"),
        "clock" | "alarms" => Some("ms-clock:"),
        "spotify" => Some("spotify:"),
        "edge" | "microsoft edge" => Some("msedge.exe"),
        "chrome" | "google chrome" => Some("chrome.exe"),
        "brave" => Some("brave.exe"),
        "firefox" => Some("firefox.exe"),
        "terminal" | "command prompt" | "cmd" => Some("cmd.exe"),
        _ => None,
    };
    if let Some(uri) = builtin {
        open_target(uri);
        return;
    }

    // C. Exact or partial match in Start Menu .lnk index
    if let Some(path) = app_index.get(target) {
        open_target(&path.to_string_lossy());
        return;
    }
    if let Some((_, path)) = app_index.iter().find(|(k, _)| k.contains(target)) {
        open_target(&path.to_string_lossy());
        return;
    }

    log_msg(&format!("App not found: \"{target}\""));
}

fn map_windows_setting(name: &str) -> Option<&'static str> {
    match name {
        "wifi" | "wi-fi" => Some("ms-settings:network-wifi"),
        "network" | "internet" => Some("ms-settings:network-status"),
        "bluetooth" => Some("ms-settings:bluetooth"),
        "display" | "screen" | "brightness" => Some("ms-settings:display"),
        "sound" | "audio" | "volume" => Some("ms-settings:sound"),
        "notifications" => Some("ms-settings:notifications"),
        "power" | "sleep" | "battery" => Some("ms-settings:powersleep"),
        "storage" => Some("ms-settings:storagesense"),
        "personalization" | "background" | "wallpaper" => Some("ms-settings:personalization"),
        "colors" | "dark mode" | "theme" => Some("ms-settings:colors"),
        "taskbar" => Some("ms-settings:taskbar"),
        "apps" | "installed apps" => Some("ms-settings:appsfeatures"),
        "default apps" => Some("ms-settings:defaultapps"),
        "startup" | "startup apps" => Some("ms-settings:startupapps"),
        "privacy" => Some("ms-settings:privacy"),
        "speech" => Some("ms-settings:privacy-speech"),
        "microphone" | "mic" => Some("ms-settings:privacy-microphone"),
        "update" | "windows update" => Some("ms-settings:windowsupdate"),
        "about" | "system" => Some("ms-settings:about"),
        "mouse" => Some("ms-settings:mousetouchpad"),
        "keyboard" => Some("ms-settings:typing"),
        "time" | "date" => Some("ms-settings:dateandtime"),
        _ => None,
    }
}

fn open_target(target: &str) {
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn set_dark_mode(dark: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if err.is_ok() {
            let val: u32 = if dark { 0 } else { 1 };
            let bytes = val.to_le_bytes();
            let _ = RegSetValueExW(hkey, w!("AppsUseLightTheme"), 0, REG_DWORD, Some(&bytes));
            let _ = RegSetValueExW(hkey, w!("SystemUsesLightTheme"), 0, REG_DWORD, Some(&bytes));
            let _ = RegCloseKey(hkey);

            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(w!("ImmersiveColorSet").as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                1000,
                None,
            );
        }
    }
}

fn toggle_desktop_icons() {
    unsafe {
        let mut def_view = HWND::default();

        if let Ok(progman) = FindWindowW(w!("Progman"), None) {
            if let Ok(dv) = FindWindowExW(progman, None, w!("SHELLDLL_DefView"), None) {
                def_view = dv;
            }
        }

        if def_view.is_invalid() {
            let mut worker = HWND::default();
            while let Ok(w) = FindWindowExW(None, worker, w!("WorkerW"), None) {
                worker = w;
                if let Ok(dv) = FindWindowExW(worker, None, w!("SHELLDLL_DefView"), None) {
                    def_view = dv;
                    break;
                }
            }
        }

        if !def_view.is_invalid() {
            let _ = SendMessageW(def_view, WM_COMMAND, WPARAM(0x7402), LPARAM(0));
        }
    }
}

fn close_app_by_name(target: &str) {
    struct SearchData<'a> {
        query: &'a str,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let data = &*(lparam.0 as *const SearchData);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }

        let mut title_buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut title_buf);
        let title = if len > 0 {
            String::from_utf16_lossy(&title_buf[..len as usize]).to_lowercase()
        } else {
            String::new()
        };

        if title == "voicecontroloverlay" {
            return BOOL(1);
        }

        let mut matched = !title.is_empty() && title.contains(data.query);

        if !matched {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                if let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let mut buf = [0u16; 512];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(
                        proc_h,
                        PROCESS_NAME_WIN32,
                        windows::core::PWSTR(buf.as_mut_ptr()),
                        &mut n,
                    )
                    .is_ok()
                    {
                        let exe = String::from_utf16_lossy(&buf[..n as usize])
                            .to_lowercase();
                        let fname = exe.rsplit('\\').next().unwrap_or("");
                        if fname.contains(data.query) {
                            matched = true;
                        }
                    }
                    let _ = CloseHandle(proc_h);
                }
            }
        }

        if matched {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            return BOOL(0); // Stop after closing the matching window
        }
        BOOL(1)
    }

    let data = SearchData { query: target };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&data as *const _ as isize));
    }
}

fn type_unicode(text: &str) {
    let mut inputs = Vec::new();
    for unit in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

fn send_key(vk: u16) {
    send_combo(&[vk]);
}

fn send_combo(keys: &[u16]) {
    let mut inputs = Vec::with_capacity(keys.len() * 2);
    for &vk in keys {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    for &vk in keys.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_hotkey_string(combo: &str) {
    let mut keys = Vec::new();
    for part in combo.split('+') {
        match part.trim().to_lowercase().as_str() {
            "ctrl" | "control" => keys.push(VK_CONTROL.0),
            "shift" => keys.push(VK_SHIFT.0),
            "alt" => keys.push(VK_MENU.0),
            "win" => keys.push(VK_LWIN.0),
            "tab" => keys.push(VK_TAB.0),
            "enter" => keys.push(VK_RETURN.0),
            s if s.len() == 1 => {
                let ch = s.chars().next().unwrap().to_ascii_uppercase();
                keys.push(ch as u16);
            }
            _ => {}
        }
    }
    if !keys.is_empty() {
        send_combo(&keys);
    }
}

fn scroll_wheel(notches: i32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: (notches * 120) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn parse_tab_digit(s: &str) -> Option<u8> {
    match s {
        "1" | "one" | "first" => Some(1),
        "2" | "two" | "second" => Some(2),
        "3" | "three" | "third" => Some(3),
        "4" | "four" | "fourth" => Some(4),
        "5" | "five" | "fifth" => Some(5),
        "6" | "six" | "sixth" => Some(6),
        "7" | "seven" | "seventh" => Some(7),
        "8" | "eight" | "eighth" => Some(8),
        "9" | "nine" | "last" => Some(9),
        _ => None,
    }
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() >= prefix.len() && text[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}