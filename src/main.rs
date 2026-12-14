#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod hotkey;
mod overlay;
mod safety;
mod voice;

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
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
        // Single-instance guard: exit immediately if already running
        let mutex = CreateMutexW(None, false, w!("Local\\VoiceControlSingleInstanceMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = mutex {
                let _ = CloseHandle(h);
            }
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        log_msg("=== Voice Control Phase 2 started ===");

        let blocklist = safety::load_blocklist(&app_dir().join("blocklist.json"));
        let config = actions::load_config(&app_dir().join("commands.json"));
        let hold_ms = config.hold_threshold_ms;

        // Start dedicated voice + action worker thread (keeps keyboard hook instant)
        let voice_tx = voice::spawn_voice_worker(config);

        let overlay_hwnd = match overlay::create_overlay(blocklist, voice_tx.clone(), hold_ms) {
            Ok(hwnd) => hwnd,
            Err(e) => {
                log_msg(&format!("Fatal overlay error: {e}"));
                let _ = voice_tx.send(voice::VoiceCmd::Shutdown);
                if let Ok(h) = mutex {
                    let _ = CloseHandle(h);
                }
                return;
            }
        };

        let hook = match hotkey::install_hook(overlay_hwnd) {
            Ok(h) => h,
            Err(e) => {
                log_msg(&format!("Fatal keyboard hook error: {e}"));
                overlay::remove_tray_icon(overlay_hwnd);
                let _ = voice_tx.send(voice::VoiceCmd::Shutdown);
                if let Ok(h) = mutex {
                    let _ = CloseHandle(h);
                }
                return;
            }
        };

        overlay::run_message_loop();

        let _ = voice_tx.send(voice::VoiceCmd::Shutdown);
        overlay::remove_tray_icon(overlay_hwnd);
        hotkey::remove_hook(hook);

        if let Ok(h) = mutex {
            let _ = CloseHandle(h);
        }
        log_msg("=== Voice Control exited cleanly ===");
    }
}