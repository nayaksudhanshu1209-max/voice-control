#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod hotkey;
mod overlay;
mod safety;

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn log_msg(msg: &str) {
    let path = app_dir().join("voice_control.log");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{msg}");
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    log_msg("=== Voice Control started ===");

    let blocklist = safety::load_blocklist(&app_dir().join("blocklist.json"));

    let overlay_hwnd = match overlay::create_overlay(blocklist) {
        Ok(hwnd) => hwnd,
        Err(e) => {
            log_msg(&format!("Fatal overlay error: {e}"));
            return;
        }
    };

    let hook = match hotkey::install_hook(overlay_hwnd) {
        Ok(h) => h,
        Err(e) => {
            log_msg(&format!("Fatal keyboard hook error: {e}"));
            overlay::remove_tray_icon(overlay_hwnd);
            return;
        }
    };

    overlay::run_message_loop();
    overlay::remove_tray_icon(overlay_hwnd);
    hotkey::remove_hook(hook);
    log_msg("=== Voice Control exited cleanly ===");
}